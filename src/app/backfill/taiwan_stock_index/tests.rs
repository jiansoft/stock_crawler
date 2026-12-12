//! taiwan_stock_index的測試；連外的測試標 #[ignore]。

use super::*;
use crate::core::util::datetime::ymd;
use jiff::civil::Date;
use jiff::civil::date;
use jiff_sqlx::ToSqlx;

/// 只寫入指定日期那一筆：其他日期與格式不符的資料列略過，寫入後快取也有這一天。
#[tokio::test]
#[cfg_attr(
    not(feature = "integration-tests"),
    ignore = "需要外部服務（PostgreSQL），請加 --features integration-tests 執行"
)]
async fn upsert_for_date_writes_only_the_requested_day() {
    dotenvy::dotenv().ok();
    let pool = crate::infra::database::get_connection();
    if sqlx::query("SELECT 1").execute(pool).await.is_err() {
        println!("跳過 upsert_for_date_writes_only_the_requested_day：無資料庫連接");
        return;
    }
    let date = date(1989, 6, 2);
    let other = jiff::civil::date(1989, 6, 1);
    let cleanup = || async {
        sqlx::query(r#"DELETE FROM "index" WHERE category = 'TAIEX' AND "date" = ANY($1)"#)
            .bind(
                ([date, other])
                    .iter()
                    .map(|value| value.to_sqlx())
                    .collect::<Vec<_>>(),
            )
            .execute(pool)
            .await
            .expect("清除測試指數");
    };
    cleanup().await;

    let row = |day: &str, index: &str| -> Vec<String> {
        [day, "1,000", "2,000", "300", index, "-12.5"]
            .map(String::from)
            .to_vec()
    };
    let data = vec![
        row("78/06/01", "9,000.00"),
        row("78/06/02", "9,123.45"),
        vec!["78/06/02".to_string()],
    ];
    assert_eq!(upsert_for_date(Some(data), date).await, 1);
    assert_eq!(upsert_for_date(None, date).await, 0);

    let saved: Vec<(Date, rust_decimal::Decimal, rust_decimal::Decimal)> = sqlx::query_as::<_, (jiff_sqlx::Date, rust_decimal::Decimal, rust_decimal::Decimal)>(
        r#"SELECT "date", index, change FROM "index" WHERE category = 'TAIEX' AND "date" = ANY($1)"#,
    )
    .bind(([date, other]).iter().map(|value| value.to_sqlx()).collect::<Vec<_>>())
    .fetch_all(pool)
    .await.map(|rows| rows.into_iter().map(|(c0, c1, c2)| (crate::infra::database::jiff_types::from_wire(c0), c1, c2)).collect::<Vec<_>>())
    .expect("讀回測試指數");
    assert_eq!(
        saved,
        vec![(
            date,
            rust_decimal::Decimal::new(912_345, 2),
            rust_decimal::Decimal::new(-125, 1)
        )]
    );
    assert!(SHARE.get_stock_index("1989-06-02-TAIEX").is_some());

    cleanup().await;
}

/// 以本機 mock server 取代 TWSE（G15）：排程入口與指定日期回補的連外分支。
mod mock_sources {
    use rust_decimal::Decimal;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;
    use crate::core::util::http::mock_origin::with_origins;
    use crate::domain::market_index::entity::MarketIndex;

    const TWSE: &str = "https://www.twse.com.tw";
    const FMTQIK: &str = "/exchangeReport/FMTQIK";

    /// TWSE 整月指數的一列：日期、成交股數、成交金額、成交筆數、指數、漲跌點數。
    fn row(day: &str, index: &str) -> serde_json::Value {
        serde_json::json!([day, "1,000", "2,000", "300", index, "-12.5"])
    }

    /// 回應固定內容的 FMTQIK mock server。
    async fn index_server(status: u16, body: serde_json::Value) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(FMTQIK))
            .respond_with(ResponseTemplate::new(status).set_body_json(body))
            .mount(&server)
            .await;
        server
    }

    fn day(month: u32, day: u32) -> Date {
        ymd(1989, month, day).expect("固定日期合法")
    }

    /// 讀回 1989 年測試日期的 TAIEX 指數，依日期排序。
    async fn saved(dates: &[Date]) -> Vec<(Date, Decimal)> {
        sqlx::query_as::<_, (jiff_sqlx::Date, Decimal)>(
            r#"SELECT "date", index FROM "index" WHERE category = 'TAIEX' AND "date" = ANY($1) ORDER BY "date""#,
        )
        .bind(dates.iter().map(|value| value.to_sqlx()).collect::<Vec<_>>())
        .fetch_all(crate::infra::database::get_connection())
        .await.map(|rows| rows.into_iter().map(|(c0, c1)| (crate::infra::database::jiff_types::from_wire(c0), c1)).collect::<Vec<_>>())
        .expect("讀回測試指數")
    }

    async fn cleanup(dates: &[Date]) {
        sqlx::query(r#"DELETE FROM "index" WHERE category = 'TAIEX' AND "date" = ANY($1)"#)
            .bind(
                dates
                    .iter()
                    .map(|value| value.to_sqlx())
                    .collect::<Vec<_>>(),
            )
            .execute(crate::infra::database::get_connection())
            .await
            .expect("清除測試指數");
    }

    /// stat 不是 OK（休市、查無資料）時兩個入口都直接結束，不碰資料庫。
    #[tokio::test]
    async fn non_ok_stat_writes_nothing() {
        let server = index_server(
            200,
            serde_json::json!({ "stat": "很抱歉，沒有符合條件的資料!" }),
        )
        .await;

        let (scheduled, backfilled) = with_origins(&[(TWSE, &server.uri())], async {
            (execute().await, execute_for_date(day(7, 3)).await)
        })
        .await;

        scheduled.expect("stat 非 OK 不算錯誤");
        assert_eq!(backfilled.expect("stat 非 OK 不算錯誤"), 0);
        let requests = server.received_requests().await.unwrap_or_default();
        assert_eq!(requests.len(), 2);
    }

    /// TWSE 回 HTTP 500 時兩個入口都回錯誤。
    #[tokio::test]
    async fn http_error_is_returned() {
        let server = index_server(500, serde_json::json!({})).await;

        let (scheduled, backfilled) = with_origins(&[(TWSE, &server.uri())], async {
            (execute().await, execute_for_date(day(7, 3)).await)
        })
        .await;

        assert!(scheduled.is_err(), "排程入口要把連線錯誤往上傳");
        assert!(backfilled.is_err(), "回補入口要把連線錯誤往上傳");
    }

    /// 排程入口寫入整月中快取還沒有的交易日；快取已有的那天不重寫。
    #[tokio::test]
    #[cfg_attr(
        not(feature = "integration-tests"),
        ignore = "需要外部服務（PostgreSQL），請加 --features integration-tests 執行"
    )]
    async fn execute_saves_days_missing_from_cache() {
        dotenvy::dotenv().ok();
        if crate::infra::database::ping().await.is_err() {
            println!("跳過 execute_saves_days_missing_from_cache：無資料庫連接");
            return;
        }
        let dates = [day(7, 5), day(7, 6)];
        cleanup(&dates).await;
        let cached = MarketIndex::new(
            "TAIEX".to_string(),
            dates[0],
            Decimal::new(8_000, 0),
            Decimal::ZERO,
            Decimal::ZERO,
            Decimal::ZERO,
            Decimal::ZERO,
        );
        SHARE
            .set_stock_index(format!("{}-TAIEX", dates[0]), cached)
            .await;
        let server = index_server(
            200,
            serde_json::json!({
                "stat": "OK",
                "data": [row("78/07/05", "9,000.00"), row("78/07/06", "9,123.45"), ["78/07/06"]]
            }),
        )
        .await;

        with_origins(&[(TWSE, &server.uri())], execute())
            .await
            .expect("execute");

        assert_eq!(
            saved(&dates).await,
            vec![(dates[1], Decimal::new(912_345, 2))],
            "快取已有 07-05，只寫 07-06"
        );
        assert!(SHARE.get_stock_index("1989-07-06-TAIEX").is_some());
        cleanup(&dates).await;
    }

    /// 指定日期回補只寫那一天，同月份其他交易日略過。
    #[tokio::test]
    #[cfg_attr(
        not(feature = "integration-tests"),
        ignore = "需要外部服務（PostgreSQL），請加 --features integration-tests 執行"
    )]
    async fn execute_for_date_writes_only_requested_day() {
        dotenvy::dotenv().ok();
        if crate::infra::database::ping().await.is_err() {
            println!("跳過 execute_for_date_writes_only_requested_day：無資料庫連接");
            return;
        }
        let dates = [day(7, 10), day(7, 11)];
        cleanup(&dates).await;
        let server = index_server(
            200,
            serde_json::json!({
                "stat": "ok",
                "data": [row("78/07/10", "9,500.00"), row("78/07/11", "9,600.00")]
            }),
        )
        .await;

        let written = with_origins(&[(TWSE, &server.uri())], execute_for_date(dates[1]))
            .await
            .expect("execute_for_date");

        assert_eq!(written, 1);
        assert_eq!(
            saved(&dates).await,
            vec![(dates[1], Decimal::new(9_600, 0))]
        );
        cleanup(&dates).await;
    }

    /// 整月回補寫入同年同月的每個交易日，其他月份與格式不符的列略過；
    /// stat 不是 OK 時寫 0 筆、HTTP 錯誤往上傳。
    #[tokio::test]
    #[cfg_attr(
        not(feature = "integration-tests"),
        ignore = "需要外部服務（PostgreSQL），請加 --features integration-tests 執行"
    )]
    async fn execute_for_month_writes_every_day_of_the_month() {
        dotenvy::dotenv().ok();
        if crate::infra::database::ping().await.is_err() {
            println!("跳過 execute_for_month_writes_every_day_of_the_month：無資料庫連接");
            return;
        }
        let dates = [day(8, 1), day(8, 2), day(9, 1)];
        cleanup(&dates).await;
        let server = index_server(
            200,
            serde_json::json!({
                "stat": "OK",
                "data": [
                    row("78/08/01", "9,700.00"),
                    row("78/08/02", "9,800.00"),
                    row("78/09/01", "9,900.00"),
                    ["78/08/03"]
                ]
            }),
        )
        .await;
        let empty = index_server(200, serde_json::json!({ "stat": "查無資料" })).await;
        let broken = index_server(500, serde_json::json!({})).await;

        let written = with_origins(&[(TWSE, &server.uri())], execute_for_month(day(8, 15)))
            .await
            .expect("execute_for_month");
        let none = with_origins(&[(TWSE, &empty.uri())], execute_for_month(day(8, 15)))
            .await
            .expect("stat 非 OK 不算錯誤");
        let failed = with_origins(&[(TWSE, &broken.uri())], execute_for_month(day(8, 15))).await;

        assert_eq!((written, none), (2, 0));
        assert!(failed.is_err(), "連線錯誤要往上傳");
        assert_eq!(
            saved(&dates).await,
            vec![
                (dates[0], Decimal::new(9_700, 0)),
                (dates[1], Decimal::new(9_800, 0))
            ]
        );
        cleanup(&dates).await;
    }
}

#[tokio::test]
#[ignore]
async fn test_execute() {
    dotenvy::dotenv().ok();
    SHARE.load().await;
    tracing::debug!("開始 execute");

    match execute().await {
        Ok(_) => {}
        Err(why) => {
            tracing::debug!("Failed to execute because {:?}", why);
        }
    }

    tracing::debug!("結束 execute");
}
