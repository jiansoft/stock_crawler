//! 加權報酬指數回補的測試：以本機 mock server 取代 TWSE，寫入隔離測試庫 1989 年的日期。

use jiff::civil::date;
use rust_decimal_macros::dec;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::*;
use crate::core::util::http::mock_origin::with_origins;

const TWSE: &str = "https://www.twse.com.tw";

/// 漲跌點數以前一筆計算，沒有前一筆時為 0；量值欄位存 0。
#[test]
fn entity_uses_previous_close_for_change() {
    let first = entity(date(2003, 1, 2), dec!(4524.92), None);
    assert_eq!(first.category, CATEGORY);
    assert_eq!(first.change, Decimal::ZERO);
    assert_eq!(first.trade_value, Decimal::ZERO);
    let next = entity(date(2003, 1, 3), dec!(4626.36), Some(dec!(4524.92)));
    assert_eq!(next.change, dec!(101.44));
}

/// 回應 `date` 參數指定月份的 mock。
async fn mount_month(server: &MockServer, month: &str, rows: serde_json::Value) {
    Mock::given(method("GET"))
        .and(path("/rwd/zh/TAIEX/MFI94U"))
        .and(query_param("date", month))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"stat": "OK", "data": rows})),
        )
        .expect(1)
        .mount(server)
        .await;
}

/// 讀回測試月份的報酬指數 `(日期, 指數, 漲跌)`。
async fn saved() -> Vec<(Date, Decimal, Decimal)> {
    sqlx::query_as::<_, (jiff_sqlx::Date, Decimal, Decimal)>(
        r#"SELECT "date", index, change FROM "index"
           WHERE category = $1 AND "date" BETWEEN '1989-05-01' AND '1989-07-31' ORDER BY "date""#,
    )
    .bind(CATEGORY)
    .fetch_all(crate::infra::database::get_connection())
    .await
    .map(|rows| {
        rows.into_iter()
            .map(|(day, index, change)| {
                (
                    crate::infra::database::jiff_types::from_wire(day),
                    index,
                    change,
                )
            })
            .collect()
    })
    .expect("讀回測試報酬指數")
}

async fn cleanup() {
    sqlx::query(
        r#"DELETE FROM "index" WHERE category = $1 AND "date" BETWEEN '1989-05-01' AND '1989-07-31'"#,
    )
    .bind(CATEGORY)
    .execute(crate::infra::database::get_connection())
    .await
    .expect("清除測試報酬指數");
}

/// 每日更新抓上月與本月；區間回補只寫範圍內的日子，漲跌接續前一筆（跨月也是），
/// 起日前一筆從資料庫讀；某月抓取失敗回錯誤。
#[tokio::test]
#[cfg_attr(
    not(feature = "integration-tests"),
    ignore = "需要外部服務（PostgreSQL），請加 --features integration-tests 執行"
)]
async fn execute_and_backfill_write_total_return_rows() {
    dotenvy::dotenv().ok();
    if crate::infra::database::ping().await.is_err() {
        println!("跳過 execute_and_backfill_write_total_return_rows：無資料庫連接");
        return;
    }
    cleanup().await;

    let server = MockServer::start().await;
    mount_month(
        &server,
        "19890601",
        serde_json::json!([["78/06/29", "1,000.00"], ["78/06/30", "1,010.50"]]),
    )
    .await;
    mount_month(
        &server,
        "19890701",
        serde_json::json!([["78/07/03", "1,020.00"], ["78/07/04", "990.00"]]),
    )
    .await;
    let written = with_origins(&[(TWSE, &server.uri())], execute(date(1989, 7, 3)))
        .await
        .expect("每日更新");
    assert_eq!(written, 3, "只寫到 07-03");
    assert_eq!(
        saved().await,
        vec![
            (date(1989, 6, 29), dec!(1000.00), Decimal::ZERO),
            (date(1989, 6, 30), dec!(1010.50), dec!(10.50)),
            (date(1989, 7, 3), dec!(1020.00), dec!(9.50)),
        ]
    );

    // 從 07-04 起補：前一筆 07-03 從資料庫讀，漲跌 990 − 1020。
    let server = MockServer::start().await;
    mount_month(
        &server,
        "19890701",
        serde_json::json!([["78/07/03", "1,020.00"], ["78/07/04", "990.00"]]),
    )
    .await;
    let written = with_origins(
        &[(TWSE, &server.uri())],
        backfill(
            date(1989, 7, 4),
            date(1989, 7, 31),
            Duration::from_millis(1),
        ),
    )
    .await
    .expect("區間回補");
    assert_eq!(written, 1);
    assert_eq!(
        saved().await.last(),
        Some(&(date(1989, 7, 4), dec!(990.00), dec!(-30.00)))
    );

    // 跨月且有暫停：五月沒有 mock（404）→ 錯誤訊息含月份。
    let err = with_origins(
        &[(TWSE, &server.uri())],
        backfill(
            date(1989, 5, 1),
            date(1989, 6, 30),
            Duration::from_millis(1),
        ),
    )
    .await
    .expect_err("五月抓取失敗");
    assert!(format!("{err:#}").contains("1989-05"), "{err:#}");

    cleanup().await;
}
