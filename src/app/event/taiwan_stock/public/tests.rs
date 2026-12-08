//! 公開發行事件的測試。

use crate::core::util::datetime::today;
use crate::infra::cache::SHARE;
use jiff::ToSpan;
use jiff::civil::Date;
use rust_decimal_macros::dec;

use super::*;

/// 驗證公開申購提醒流程可執行。
#[tokio::test]
#[cfg_attr(
    not(feature = "integration-tests"),
    ignore = "需要外部服務（PostgreSQL/Redis），請加 --features integration-tests 執行"
)]
async fn test_execute() {
    dotenvy::dotenv().ok();
    SHARE.load().await;
    tracing::info!("開始 execute");
    //let date = ymd(2023, 6, 15);
    //let today: Date = Local::today().datetime();
    match execute().await {
        Ok(_) => {}
        Err(why) => {
            tracing::debug!("Failed to execute because: {why:?}");
        }
    }

    tracing::info!("結束 execute");
}

/// 承銷價或參考價為 0 時無法計算價差；否則以承銷價為分母算百分比（與券商申購頁相同）。
#[test]
fn calculate_price_change_handles_missing_prices() {
    assert_eq!(calculate_price_change(Decimal::ZERO, dec!(60)), " - ");
    assert_eq!(calculate_price_change(dec!(50), Decimal::ZERO), " - ");
    assert_eq!(
        calculate_price_change(dec!(50), dec!(60)),
        "價差︰10 (20.00%) "
    );
    assert_eq!(
        calculate_price_change(dec!(60), dec!(50)),
        "價差︰-10 (-16.67%) "
    );
    assert_eq!(
        calculate_price_change(dec!(72), dec!(96.5)),
        "價差︰24.5 (34.03%) ",
        "宏偉 2026-12-08：券商申購頁顯示 34.03%"
    );
}

/// 興櫃參考價：第一次需要時抓一次，之後直接查表；讀不到時為 None。
mod emerging {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;
    use crate::core::util::http::mock_origin::with_origins;

    #[tokio::test]
    async fn emerging_price_fetches_once_and_caches() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/openapi/v1/tpex_esb_latest_statistics"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"SecuritiesCompanyCode": "4565", "LatestPrice": "96.5"}
            ])))
            .expect(1)
            .mount(&server)
            .await;
        let uri = server.uri();
        let origins = [("https://www.tpex.org.tw", uri.as_str())];

        let mut cache = None;
        let first = with_origins(&origins, emerging_price(&mut cache, "4565")).await;
        let second = with_origins(&origins, emerging_price(&mut cache, "9999")).await;

        assert_eq!(first, Some(dec!(96.5)));
        assert_eq!(second, None, "不在興櫃清單的股票沒有參考價，也不重抓");
    }

    #[tokio::test]
    async fn emerging_price_is_none_when_tpex_fails() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(500))
            .mount(&server)
            .await;
        let uri = server.uri();
        let origins = [("https://www.tpex.org.tw", uri.as_str())];

        let mut cache = None;
        let price = with_origins(&origins, emerging_price(&mut cache, "4565")).await;

        assert_eq!(price, None);
        assert_eq!(
            cache,
            Some(HashMap::new()),
            "失敗後記成空表，同一次提醒不再重抓"
        );
    }
}

/// 以本機 mock server 取代證交所公開申購公告（G15），驗證提醒流程（G17）。
mod mock_sources {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;
    use crate::core::util::http::mock_origin::with_origins;
    use crate::infra::database;
    use crate::infra::nosql::redis::CLIENT;

    const PUBLIC_PATH: &str = "/rwd/zh/announcement/publicForm";
    const OPEN: &str = "79979P";
    const CLOSED: &str = "79979Q";
    const BOND: &str = "79979R";

    /// 民國年格式（`115/07/14`），與公告表格一致。
    fn roc(date: Date) -> String {
        format!(
            "{}/{:02}/{:02}",
            date.year() - 1911,
            date.month(),
            date.day()
        )
    }

    /// 公告表格的一列（12 欄）。
    fn row(symbol: &str, market: &str, start: Date, end: Date) -> Vec<String> {
        [
            "1",
            &roc(end),
            "測試申購",
            symbol,
            market,
            &roc(start),
            &roc(end),
            "1,000",
            "1,000",
            "50.00",
            "50.00",
            &roc(end),
        ]
        .map(str::to_string)
        .to_vec()
    }

    async fn cleanup() {
        for symbol in [OPEN, CLOSED, BOND] {
            let _ = CLIENT.delete(&format!("Public:{symbol}")).await;
        }
    }

    /// 只提醒申購期間包含今天的股票並設略過旗標；公債與已截止的不處理，第二次執行直接略過。
    #[tokio::test]
    #[cfg_attr(
        not(feature = "integration-tests"),
        ignore = "需要外部服務（PostgreSQL、Redis），請加 --features integration-tests 執行"
    )]
    async fn execute_flags_open_offerings_only() {
        dotenvy::dotenv().ok();
        if database::ping().await.is_err() || CLIENT.ping().await.is_err() {
            println!("跳過 execute_flags_open_offerings_only：無資料庫或 Redis 連接");
            return;
        }
        cleanup().await;
        // 申購期間由公告決定，必須以今天為準才會進入提醒分支；只寫 Redis 旗標，不寫資料庫。
        let today = today();
        let yesterday = today - 1.days();
        let tomorrow = today + 1.days();
        let last_week = today - 7.days();
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(PUBLIC_PATH))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "stat": "OK",
                "date": "",
                "title": "公開申購公告",
                "fields": [],
                "notes": [],
                "total": 3,
                "data": [
                    row(OPEN, "上市", yesterday, tomorrow),
                    row(CLOSED, "上櫃", last_week, yesterday),
                    row(BOND, "中央登錄公債", yesterday, tomorrow),
                ]
            })))
            .expect(2)
            .mount(&server)
            .await;

        // 假代號不在資料庫，參考價會改查興櫃行情；回空清單，不連到真正的櫃買中心。
        let tpex = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .mount(&tpex)
            .await;

        let uri = server.uri();
        let tpex_uri = tpex.uri();
        let origins = [
            ("https://www.twse.com.tw", uri.as_str()),
            ("https://www.tpex.org.tw", tpex_uri.as_str()),
        ];
        let first = with_origins(&origins, execute()).await;
        let open_flagged = CLIENT.get_bool(&format!("Public:{OPEN}")).await;
        let closed_flagged = CLIENT.get_bool(&format!("Public:{CLOSED}")).await;
        let bond_flagged = CLIENT.get_bool(&format!("Public:{BOND}")).await;
        let second = with_origins(&origins, execute()).await;
        cleanup().await;

        assert!(first.is_ok(), "{first:?}");
        assert!(second.is_ok(), "已設旗標時應略過而非失敗：{second:?}");
        assert!(
            matches!(open_flagged, Ok(true)),
            "申購中應設旗標：{open_flagged:?}"
        );
        assert!(
            matches!(closed_flagged, Ok(false)),
            "已截止不應設旗標：{closed_flagged:?}"
        );
        assert!(
            matches!(bond_flagged, Ok(false)),
            "中央登錄公債不提醒：{bond_flagged:?}"
        );
    }

    /// 公告回應的 stat 不是 OK 時不提醒也不報錯。
    #[tokio::test]
    async fn execute_ignores_non_ok_stat() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(PUBLIC_PATH))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "stat": "很抱歉，沒有符合條件的資料!",
                "date": "",
                "title": "",
                "fields": [],
                "notes": [],
                "total": 0,
                "data": []
            })))
            .expect(1)
            .mount(&server)
            .await;

        let uri = server.uri();
        let result = with_origins(&[("https://www.twse.com.tw", &uri)], execute()).await;

        assert!(result.is_ok(), "{result:?}");
    }
}
