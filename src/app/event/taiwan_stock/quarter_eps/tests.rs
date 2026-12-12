//! 台股季 EPS 更新事件的測試。

use crate::core::declare::Quarter;
use crate::core::util::datetime::TaipeiDateTime;
use crate::infra::cache::SHARE;
use rust_decimal_macros::dec;
use std::time::Duration;

use super::*;

#[tokio::test]
#[cfg_attr(
    not(feature = "integration-tests"),
    ignore = "需要外部服務（PostgreSQL/Redis），請加 --features integration-tests 執行"
)]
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

#[tokio::test]
#[cfg_attr(
    not(feature = "integration-tests"),
    ignore = "需要外部服務（PostgreSQL/Redis），請加 --features integration-tests 執行"
)]
async fn test_process_eps() {
    dotenvy::dotenv().ok();
    SHARE.load().await;
    tracing::info!("開始 process_eps");
    match process_eps(
        StockExchangeMarket::Listed,
        2023,
        Quarter::Q4,
        &HashSet::new(),
        &HashMap::new(),
    )
    .await
    {
        Ok(_) => {}
        Err(why) => {
            tracing::debug!("Failed to process_eps because: {:?}", why);
        }
    }

    tracing::info!("結束 process_eps");
    tokio::time::sleep(Duration::from_secs(1)).await;
}

#[test]
fn single_quarter_eps_prefers_complete_recorded_quarters() {
    let none = EarlierQuarters::default();
    assert_eq!(
        single_quarter_eps(Quarter::Q1, dec!(0.43), none, None),
        Some(dec!(0.43)),
        "Q1 的來源值就是單季"
    );
    let complete = EarlierQuarters {
        sum: dec!(0.59),
        count: 2,
    };
    assert_eq!(
        single_quarter_eps(Quarter::Q3, dec!(0.54), complete, Some(dec!(0.60))),
        Some(dec!(-0.05)),
        "前兩季收齊：累計減已收錄合計（與 Yahoo 的 Q4 算法一致）"
    );
    let missing_q1 = EarlierQuarters {
        sum: dec!(12.15),
        count: 1,
    };
    assert_eq!(
        single_quarter_eps(Quarter::Q3, dec!(10.85), missing_q1, Some(dec!(21.50))),
        Some(dec!(-10.65)),
        "7856 2026Q3：缺 Q1 時改減來源 Q2 累計，不是 10.85 − 12.15"
    );
    assert_eq!(
        single_quarter_eps(Quarter::Q2, dec!(0.78), none, None),
        None,
        "6825 2026Q2：沒有 Q1 也沒有來源上一季累計，不能把累計值當單季寫入"
    );
}

/// 以本機 mock server 取代公開資訊觀測站（G15），驗證單一目標季度的抓取與寫回（G17）。
mod mock_sources {
    use rust_decimal::Decimal;
    use rust_decimal_macros::dec;
    use wiremock::matchers::{body_string_contains, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;
    use crate::core::util::http::mock_origin::with_origins;
    use crate::domain::registry::entity::Stock;
    use crate::infra::database;

    const SYMBOL: &str = "79979E";
    const EPS_PATH: &str = "/mops/web/ajax_t163sb19";
    /// 固定歷史年度，避免與正式資料或其他測試的季報混在一起。
    const YEAR: i32 = 2019;

    /// 一列 9 欄的 MOPS 季 EPS 表格；`eps` 為來源的累計 EPS。
    fn eps_page(eps: &str) -> String {
        format!(
            "<html><body><table>\
             <tr><th>公司代號</th></tr>\
             <tr><td>{SYMBOL}</td><td>測試</td><td>1</td><td>{eps}</td>\
             <td>0</td><td>0</td><td>0</td><td>0</td><td>0</td></tr>\
             </table></body></html>"
        )
    }

    fn html(body: String) -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_raw(body, "text/html; charset=utf-8")
    }

    async fn cleanup(pool: &sqlx::PgPool) {
        for sql in [
            "DELETE FROM financial_statement WHERE security_code = $1",
            "DELETE FROM stocks WHERE stock_symbol = $1",
        ] {
            let _ = sqlx::query(sql).bind(SYMBOL).execute(pool).await;
        }
        if let Ok(mut cache) = SHARE.stocks.write() {
            cache.remove(SYMBOL);
        }
    }

    /// 解析時只收股票主檔快取裡有的代號。
    fn cache_symbol() {
        SHARE.stocks.write().expect("stocks 快取可寫入").insert(
            SYMBOL.to_string(),
            Stock::reconstitute(
                SYMBOL.to_string(),
                "季 EPS 測試".to_string(),
                false,
                Decimal::ZERO,
                Decimal::ZERO,
                Decimal::ZERO,
                TaipeiDateTime::now(),
                2,
                0,
                0,
                0,
                Decimal::ZERO,
            ),
        );
    }

    /// 上市各季回傳的累計 EPS（`season=0N`）。
    async fn mount_listed(server: &MockServer, seasons: &[(&str, &str)]) {
        for (season, eps) in seasons {
            Mock::given(method("POST"))
                .and(path(EPS_PATH))
                .and(body_string_contains("TYPEK=sii"))
                .and(body_string_contains(format!("season={season}")))
                .respond_with(html(eps_page(eps)))
                .expect(1)
                .mount(server)
                .await;
        }
    }

    async fn saved_eps(pool: &sqlx::PgPool, quarter: &str) -> Option<Decimal> {
        sqlx::query_scalar(
            "SELECT earnings_per_share FROM financial_statement WHERE security_code = $1 AND year = $2 AND quarter = $3",
        )
        .bind(SYMBOL)
        .bind(YEAR)
        .bind(quarter)
        .fetch_optional(pool)
        .await
        .expect("查詢季報")
    }

    /// 資料庫已收錄 Q1 時，Q2 以「來源 Q2 累計 − 已收錄 Q1」還原單季（來源 Q1 累計故意不同）；
    /// 上櫃來源失敗只記錄，不中斷流程。
    #[tokio::test]
    #[cfg_attr(
        not(feature = "integration-tests"),
        ignore = "需要外部服務（PostgreSQL），請加 --features integration-tests 執行"
    )]
    async fn process_target_report_saves_single_quarter_eps() {
        dotenvy::dotenv().ok();
        if database::ping().await.is_err() {
            println!("跳過 process_target_report_saves_single_quarter_eps：無資料庫連接");
            return;
        }
        let pool = database::get_connection();
        cleanup(pool).await;
        sqlx::query(
            r#"INSERT INTO stocks ("SecurityCode", "Name", stock_symbol, stock_exchange_market_id, "SuspendListing") VALUES ($1, '季 EPS 測試', $1, 2, false)"#,
        )
        .bind(SYMBOL)
        .execute(pool)
        .await
        .expect("種入股票");
        sqlx::query(
            "INSERT INTO financial_statement (security_code, year, quarter, earnings_per_share) VALUES ($1, $2, 'Q1', 1.5)",
        )
        .bind(SYMBOL)
        .bind(YEAR)
        .execute(pool)
        .await
        .expect("種入 Q1 季報");
        cache_symbol();

        let server = MockServer::start().await;
        mount_listed(&server, &[("02", "4.00"), ("01", "1.47")]).await;
        Mock::given(method("POST"))
            .and(path(EPS_PATH))
            .and(body_string_contains("TYPEK=otc"))
            .respond_with(ResponseTemplate::new(500))
            .mount(&server)
            .await;

        let uri = server.uri();
        let result = with_origins(
            &[("https://mopsov.twse.com.tw", &uri)],
            process_target_report(ReportQuarter {
                year: YEAR,
                quarter: Quarter::Q2,
            }),
        )
        .await;

        let saved = saved_eps(pool, "Q2").await;
        cleanup(pool).await;

        assert!(result.is_ok(), "上櫃來源失敗不應讓流程回報錯誤：{result:?}");
        assert_eq!(
            saved,
            Some(dec!(2.5)),
            "Q2 累計 4.00 扣掉已收錄的 Q1 1.5（不是來源的 1.47）"
        );
    }

    /// 缺 Q1 時以來源 Q1 累計相減；已收錄的股票不覆寫、無法還原的不寫。
    #[tokio::test]
    #[cfg_attr(
        not(feature = "integration-tests"),
        ignore = "需要外部服務（PostgreSQL），請加 --features integration-tests 執行"
    )]
    async fn process_eps_handles_missing_earlier_quarters_and_recorded_symbols() {
        dotenvy::dotenv().ok();
        if database::ping().await.is_err() {
            println!(
                "跳過 process_eps_handles_missing_earlier_quarters_and_recorded_symbols：無資料庫連接"
            );
            return;
        }
        let pool = database::get_connection();
        cleanup(pool).await;
        cache_symbol();

        // 缺 Q1：Q2 累計 4.00 − 來源 Q1 累計 1.50。
        let server = MockServer::start().await;
        mount_listed(&server, &[("02", "4.00"), ("01", "1.50")]).await;
        let uri = server.uri();
        let missing_q1 = with_origins(
            &[("https://mopsov.twse.com.tw", &uri)],
            process_eps(
                StockExchangeMarket::Listed,
                YEAR,
                Quarter::Q2,
                &HashSet::new(),
                &HashMap::new(),
            ),
        )
        .await;
        let saved = saved_eps(pool, "Q2").await;
        cleanup(pool).await;
        cache_symbol();

        // 已收錄：來源有值也不覆寫。
        let recorded_server = MockServer::start().await;
        mount_listed(&recorded_server, &[("01", "9.99")]).await;
        let uri = recorded_server.uri();
        let recorded = HashSet::from([SYMBOL.to_string()]);
        let skipped = with_origins(
            &[("https://mopsov.twse.com.tw", &uri)],
            process_eps(
                StockExchangeMarket::Listed,
                YEAR,
                Quarter::Q1,
                &recorded,
                &HashMap::new(),
            ),
        )
        .await;

        // 缺 Q1、來源也沒有 Q1 累計：無法還原。
        let unrecoverable_server = MockServer::start().await;
        mount_listed(&unrecoverable_server, &[("02", "4.00")]).await;
        Mock::given(method("POST"))
            .and(path(EPS_PATH))
            .and(body_string_contains("season=01"))
            .respond_with(html(
                "<html><body><table></table></body></html>".to_string(),
            ))
            .expect(1)
            .mount(&unrecoverable_server)
            .await;
        let uri = unrecoverable_server.uri();
        let unrecoverable = with_origins(
            &[("https://mopsov.twse.com.tw", &uri)],
            process_eps(
                StockExchangeMarket::Listed,
                YEAR,
                Quarter::Q2,
                &HashSet::new(),
                &HashMap::new(),
            ),
        )
        .await;

        let rows: i64 =
            sqlx::query_scalar("SELECT count(*) FROM financial_statement WHERE security_code = $1")
                .bind(SYMBOL)
                .fetch_one(pool)
                .await
                .expect("查詢季報");
        cleanup(pool).await;

        assert!(missing_q1.is_ok(), "{missing_q1:?}");
        assert!(skipped.is_ok(), "{skipped:?}");
        assert!(unrecoverable.is_ok(), "{unrecoverable:?}");
        assert_eq!(saved, Some(dec!(2.5)), "缺 Q1 時以來源 Q1 累計相減");
        assert_eq!(rows, 0, "已收錄的不覆寫、無法還原的不寫");
    }
}
