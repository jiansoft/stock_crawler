//! 持股損益貢獻 endpoint 的資料庫語意整合測試。

use super::support::{SEED_STOCK, SYMBOL, cleanup, get, pool_or_skip, seed};
use super::*;

/// 第二檔假代號（期間內賣出）。
const SECOND: &str = "79979DC";

/// 期初持有、期間內加碼、期間內賣出三種批次與期間內股利；期間外賣出、期間後買進的不計；
/// 日期錯誤回 422。
#[tokio::test]
#[cfg_attr(
    not(feature = "integration-tests"),
    ignore = "需要外部服務（PostgreSQL），請加 --features integration-tests 執行"
)]
async fn portfolio_contribution_endpoint_db_semantics() {
    const MEMBER: i64 = 979_793;
    let Some(pool) = pool_or_skip("portfolio_contribution_endpoint_db_semantics").await else {
        return;
    };
    let clean = || async {
        for sql in [
            "DELETE FROM dividend_record_detail_more WHERE stock_ownership_details_serial IN (SELECT serial FROM stock_ownership_details WHERE member_id = $1)",
            "DELETE FROM stock_ownership_details WHERE member_id = $1",
            "DELETE FROM sell_history WHERE member_id = $1",
        ] {
            let _ = sqlx::query(sql).bind(MEMBER).execute(pool).await;
        }
        let _ = sqlx::query(r#"DELETE FROM "DailyQuotes" WHERE stock_symbol = $1"#)
            .bind(SECOND)
            .execute(pool)
            .await;
        cleanup(pool).await;
    };
    clean().await;
    seed(pool, &[SEED_STOCK]).await;
    for (symbol, day, close) in [
        (SYMBOL, "2026-02-27", 60),
        (SYMBOL, "2026-03-31", 70),
        (SECOND, "2026-02-27", 50),
        (SECOND, "2026-03-31", 40),
    ] {
        sqlx::query(r#"INSERT INTO "DailyQuotes" ("Date", stock_symbol, year, month, day, "ClosingPrice")
            VALUES ($1::date, $2, 2026, EXTRACT(MONTH FROM $1::date)::int, EXTRACT(DAY FROM $1::date)::int, $3)"#)
            .bind(day)
            .bind(symbol)
            .bind(close)
            .execute(pool)
            .await
            .expect("種入日線");
    }
    let sold_in: i64 = sqlx::query_scalar("INSERT INTO sell_history (member_id, date, security_code, number_of_shares_traded, amount) VALUES ($1, '2026-03-20', $2, 1000, 45000) RETURNING serial")
        .bind(MEMBER)
        .bind(SECOND)
        .fetch_one(pool)
        .await
        .expect("種入期間內賣出");
    let sold_before: i64 = sqlx::query_scalar("INSERT INTO sell_history (member_id, date, security_code, number_of_shares_traded, amount) VALUES ($1, '2026-02-01', $2, 100, 9999) RETURNING serial")
        .bind(MEMBER)
        .bind(SECOND)
        .fetch_one(pool)
        .await
        .expect("種入期間前賣出");
    let mut held_serial = 0_i64;
    for (symbol, shares, cost, date, sold, sell_serial) in [
        (SYMBOL, 1000_i64, -50_000, "2026-01-05", false, 0_i64),
        (SYMBOL, 500, -32_000, "2026-03-10", false, 0),
        (SYMBOL, 300, -21_000, "2026-04-02", false, 0),
        (SECOND, 1000, -48_000, "2025-12-01", true, sold_in),
        (SECOND, 100, -5_000, "2025-12-01", true, sold_before),
    ] {
        let serial: i64 = sqlx::query_scalar("INSERT INTO stock_ownership_details (member_id, security_code, share_quantity, holding_cost, date, is_sold, sell_history_serial) VALUES ($1, $2, $3, $4, $5::date, $6, $7) RETURNING serial")
            .bind(MEMBER)
            .bind(symbol)
            .bind(shares)
            .bind(cost)
            .bind(date)
            .bind(sold)
            .bind(sell_serial)
            .fetch_one(pool)
            .await
            .expect("種入持股");
        if held_serial == 0 {
            held_serial = serial;
        }
    }
    // 期間內除息的現金股利 1,500 元；期間外除權的股票股利不計。
    let dividend: i64 = sqlx::query_scalar(r#"INSERT INTO dividend (security_code, year, quarter, "ex-dividend_date1", "ex-dividend_date2") VALUES ($1, 2026, '', '2026-03-15', '2026-04-15') RETURNING serial"#)
        .bind(SYMBOL)
        .fetch_one(pool)
        .await
        .expect("種入股利");
    sqlx::query("INSERT INTO dividend_record_detail_more (stock_ownership_details_serial, dividend_record_detail_serial, dividend_serial, cash, stock_money) VALUES ($1, 1, $2, 1500, 200)")
        .bind(held_serial)
        .bind(dividend)
        .execute(pool)
        .await
        .expect("種入股利明細");

    let (status, json) = get(&format!(
        "/api/v1/portfolio/contribution?member_id={MEMBER}&from=2026-02-28&to=2026-03-31"
    ))
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["from"], "2026-02-28");
    // 期初：1000×60＋加碼成本 32,000＋1000×50；期末：1500×70＋賣出 45,000。
    assert_eq!(json["start_value"], 142_000.0, "{json}");
    assert_eq!(json["end_value"], 150_000.0, "{json}");
    assert_eq!(json["dividends"], 1_500.0, "{json}");
    assert_eq!(json["contribution"], 9_500.0, "{json}");
    let stocks = json["stocks"].as_array().expect("stocks 陣列");
    assert_eq!(stocks.len(), 2, "{json}");
    assert_eq!(stocks[0]["stock_symbol"], SYMBOL);
    assert_eq!(stocks[0]["contribution"], 14_500.0);
    assert_eq!(stocks[0]["sold"], false);
    assert_eq!(stocks[1]["stock_symbol"], SECOND);
    assert_eq!(stocks[1]["contribution"], -5_000.0);
    assert_eq!(stocks[1]["return_percent"], -10.0);
    assert_eq!(stocks[1]["sold"], true);

    let (status, _) = get(&format!(
        "/api/v1/portfolio/contribution?member_id={MEMBER}&from=2026-03-31&to=2026-03-31"
    ))
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    clean().await;
}
