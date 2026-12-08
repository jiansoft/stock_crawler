//! public的測試；連外的測試標 #[ignore]。

use super::*;
use crate::core::util::datetime::ymd;
use crate::infra::cache::SHARE;
use rust_decimal_macros::dec;

/// 以貼近 publicForm 真實回應形狀的資料驗證整列整理流程。
///
/// 涵蓋：民國日期轉西元、承銷價「-」→ None、
/// 以及欄位不足列的防護（略過而不是 panic）。
#[test]
fn map_public_items_maps_rows_and_skips_short_rows() {
    let data = vec![
        // 正常列：12 欄，日期為民國格式。
        vec![
            "1".to_string(),          // 序號
            "115/07/21".to_string(),  // 抽籤日期
            "測試公司".to_string(),   // 證券名稱
            "9999".to_string(),       // 證券代號
            "上市".to_string(),       // 發行市場
            "115/07/14".to_string(),  // 申購開始日
            "115/07/16".to_string(),  // 申購結束日
            "10,000,000".to_string(), // 承銷股數
            "8,000,000".to_string(),  // 實際承銷股數
            "50.00".to_string(),      // 承銷價(元)
            "52.50".to_string(),      // 實際承銷價(元)
            "115/07/28".to_string(),  // 撥券日期
        ],
        // 承銷價尚未公布（「-」）→ offering_price 應為 None。
        vec![
            "2".to_string(),
            "尚未公布".to_string(),
            "另一家公司".to_string(),
            "8888".to_string(),
            "上櫃".to_string(),
            "-".to_string(),
            "-".to_string(),
            "-".to_string(),
            "-".to_string(),
            "-".to_string(),
            "-".to_string(),
            "-".to_string(),
        ],
        // 欄位不足列：直接索引會 panic，必須被防護略過。
        vec!["3".to_string(), "殘缺列".to_string()],
        // 申購期間實際承銷價「未訂出」→ 改取承銷價（2026-12-07 證交所實際回應的形狀）。
        vec![
            "4".to_string(),
            "115/12/11".to_string(),
            "耐特".to_string(),
            "8058".to_string(),
            "初上市".to_string(),
            "115/12/07".to_string(),
            "115/12/09".to_string(),
            "1,000,000".to_string(),
            "1,000,000".to_string(),
            "59.8".to_string(),
            "未訂出".to_string(),
            "115/12/15".to_string(),
        ],
    ];

    let result = map_public_items(data);

    assert_eq!(result.len(), 3, "欄位不足列應被略過");

    let first = &result[0];
    assert_eq!(first.stock_symbol, "9999");
    assert_eq!(first.stock_name, "測試公司");
    assert_eq!(first.market, "上市");
    // 民國 115/07/21 → 西元 2026-07-21。
    assert_eq!(first.drawing_date, ymd(2026, 7, 21));
    assert_eq!(first.offering_start_date, ymd(2026, 7, 14));
    assert_eq!(first.issue_date, ymd(2026, 7, 28));
    // 承銷價取「實際承銷價」欄（index 10）。
    assert_eq!(first.offering_price, Some(dec!(52.50)));

    let second = &result[1];
    assert_eq!(second.stock_symbol, "8888");
    assert_eq!(second.drawing_date, None, "「尚未公布」不是日期 → None");
    assert_eq!(second.offering_price, None, "「-」無法解析 → None");

    let third = &result[2];
    assert_eq!(third.stock_symbol, "8058");
    assert_eq!(
        third.offering_price,
        Some(dec!(59.8)),
        "實際承銷價未訂出時應改取承銷價，否則通知會顯示承銷價 0"
    );
}

/// 18 欄的現行格式：主辦券商、申購股數、合格件數與中籤率；抽籤前合格件數與中籤率為 0 → None。
#[test]
fn map_public_items_reads_underwriter_and_drawing_results() {
    let row = |qualified: &str, rate: &str, actual_price: &str| -> Vec<String> {
        [
            "1",
            "115/12/14",
            "宏偉",
            "4565",
            "初上櫃",
            "115/12/08",
            "115/12/10",
            "1,449,000",
            "1,400,000",
            "72",
            actual_price,
            "115/12/18",
            "中國信託",
            "1,000",
            "未訂出",
            qualified,
            rate,
            "",
        ]
        .map(str::to_string)
        .to_vec()
    };

    let result = map_public_items(vec![
        row("0", "0", "未訂出"),
        row("123,456", "1.13", "72.5"),
    ]);

    let before = &result[0];
    assert_eq!(before.lead_underwriter, "中國信託");
    assert_eq!(before.subscription_shares, Some(1000));
    assert_eq!(
        before.underwriting_shares,
        Some(1_400_000),
        "優先取實際承銷股數"
    );
    assert_eq!(before.qualified_applications, None);
    assert_eq!(before.winning_rate, None);
    assert!(!before.offering_price_final, "實際承銷價未訂出");
    assert_eq!(before.offering_price, Some(dec!(72)));

    let after = &result[1];
    assert_eq!(after.qualified_applications, Some(123_456));
    assert_eq!(after.winning_rate, Some(dec!(1.13)));
    assert!(after.offering_price_final);
    assert_eq!(after.offering_price, Some(dec!(72.5)));
}

/// 以本機 mock server 取代證交所，驗證整次抓取失敗時的重試行為。
mod retry {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;
    use crate::core::util::http::mock_origin::with_origins;

    const PUBLIC_PATH: &str = "/rwd/zh/announcement/publicForm";
    const URL: &str =
        "https://www.twse.com.tw/rwd/zh/announcement/publicForm?date=2026&response=json";
    /// 零秒間隔：只驗證重試次數，不真的等待。
    const NO_WAIT: [Duration; 2] = [Duration::ZERO, Duration::ZERO];

    fn ok_body() -> serde_json::Value {
        serde_json::json!({
            "stat": "OK",
            "date": "2026",
            "title": "公開申購公告-抽籤日程表",
            "fields": [],
            "notes": [],
            "total": 0,
            "data": []
        })
    }

    /// 2026-12-07 08:04 的情境：第一次 404，下一次恢復正常，整體應成功。
    #[tokio::test]
    async fn fetch_with_retry_recovers_after_transient_404() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(PUBLIC_PATH))
            .respond_with(ResponseTemplate::new(404))
            .up_to_n_times(1)
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(PUBLIC_PATH))
            .respond_with(ResponseTemplate::new(200).set_body_json(ok_body()))
            .expect(1)
            .mount(&server)
            .await;

        let uri = server.uri();
        let origins = [("https://www.twse.com.tw", uri.as_str())];
        let result = with_origins(&origins, fetch_with_retry(URL, &NO_WAIT)).await;

        let res = result.expect("第二次請求恢復正常時應成功");
        assert_eq!(res.stat.as_deref(), Some("OK"));
    }

    /// 每次都失敗時，第一次加上每個間隔各重試一次，之後回傳錯誤。
    #[tokio::test]
    async fn fetch_with_retry_gives_up_after_all_delays() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(PUBLIC_PATH))
            .respond_with(ResponseTemplate::new(404))
            .expect(3)
            .mount(&server)
            .await;

        let uri = server.uri();
        let origins = [("https://www.twse.com.tw", uri.as_str())];
        let result = with_origins(&origins, fetch_with_retry(URL, &NO_WAIT)).await;

        let err = result.expect_err("重試用盡仍 404 時應回傳錯誤");
        assert!(err.to_string().contains("404"), "{err:#}");
    }
}

#[tokio::test]
#[ignore]
async fn test_visit() {
    dotenvy::dotenv().ok();
    SHARE.load().await;
    tracing::debug!("開始 visit");

    match visit().await {
        Ok(list) => {
            //dbg!(&list);
            tracing::debug!("list:{list:#?}");
        }
        Err(why) => {
            tracing::debug!("Failed to visit because: {why:?}");
        }
    }

    tracing::debug!("結束 visit");
}
