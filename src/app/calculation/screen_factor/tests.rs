//! 每日選股因子重算的整合測試（臨時庫、假代號、固定 1984 年的資料）。

use jiff::civil::date;
use jiff_sqlx::ToSqlx;

use super::*;
use crate::infra::database;

/// SA 每天都有日線與融資；SB 沒有日線、融資基期為 0。
const SYMBOLS: [&str; 2] = ["79979SA", "79979SB"];

async fn cleanup(pool: &sqlx::PgPool) {
    for sql in [
        "DELETE FROM daily_screen_factor WHERE stock_symbol = ANY($1)",
        "DELETE FROM daily_relative_strength WHERE stock_symbol = ANY($1)",
        "DELETE FROM chip_daily WHERE stock_symbol = ANY($1)",
        r#"DELETE FROM "DailyQuotes" WHERE stock_symbol = ANY($1)"#,
    ] {
        sqlx::query(sql)
            .bind(SYMBOLS)
            .execute(pool)
            .await
            .unwrap_or_else(|why| panic!("{sql}: {why}"));
    }
}

/// 1984-01-01 起連續 30 天（第 n 天成交金額 n、融資餘額 100 + n）：第 30 天的平均成交金額是第 11～30 天的
/// 平均；融資用第 29 天對第 9 天。窗口外的舊列不動，單日重算涵蓋前 10 天。
#[tokio::test]
#[cfg_attr(
    not(feature = "integration-tests"),
    ignore = "需要外部服務（PostgreSQL），請加 --features integration-tests 執行"
)]
async fn calculate_screen_factors_uses_twenty_trading_days() {
    dotenvy::dotenv().ok();
    if database::ping().await.is_err() {
        println!("跳過 calculate_screen_factors_uses_twenty_trading_days：無資料庫連接");
        return;
    }
    let pool = database::get_connection();
    cleanup(pool).await;
    let first = date(1984, 1, 1);
    let last = date(1984, 1, 30);
    for sql in [
        "INSERT INTO daily_relative_strength (date, stock_symbol, weighted_return, rs_score, rank, universe)
         SELECT $1::date + n, symbol, 1, 90, 1, 2
         FROM generate_series(0, 29) AS n CROSS JOIN unnest(ARRAY['79979SA', '79979SB']) AS symbol",
        r#"INSERT INTO "DailyQuotes" ("Date", stock_symbol, "TradeValue")
         SELECT $1::date + n, '79979SA', n + 1 FROM generate_series(0, 29) AS n"#,
        "INSERT INTO chip_daily (date, stock_symbol, margin_balance)
         SELECT $1::date + n, '79979SA', 101 + n FROM generate_series(0, 29) AS n
         UNION ALL SELECT $1::date + n, '79979SB', 0 FROM generate_series(0, 29) AS n",
        // 窗口外的舊列，確認只替換指定日期。
        "INSERT INTO daily_screen_factor (date, stock_symbol, avg_trade_value) VALUES ($1, '79979SA', 999)",
    ] {
        sqlx::query(sql)
            .bind(first.to_sqlx())
            .execute(pool)
            .await
            .unwrap_or_else(|why| panic!("{sql}: {why}"));
    }

    let written = calculate_screen_factors(last).await;
    let rows: Vec<(String, Option<f64>, Option<f64>)> = sqlx::query_as(
        "SELECT stock_symbol, avg_trade_value, margin_change_percent FROM daily_screen_factor
         WHERE stock_symbol = ANY($1) AND date IN ($2, $3) ORDER BY date, stock_symbol",
    )
    .bind(SYMBOLS)
    .bind(first.to_sqlx())
    .bind(last.to_sqlx())
    .fetch_all(pool)
    .await
    .expect("讀取選股因子");
    cleanup(pool).await;

    assert_eq!(
        written.expect("重算選股因子"),
        22,
        "01-20～01-30 共 11 天 × 2 檔"
    );
    // 第 11～30 天的平均 20.5；第 29 天 129 對第 9 天 109。
    let expected_margin = (129.0 - 109.0) * 100.0 / 109.0;
    assert_eq!(
        rows,
        [
            ("79979SA".to_owned(), Some(999.0), None),
            ("79979SA".to_owned(), Some(20.5), Some(expected_margin)),
            ("79979SB".to_owned(), None, None),
        ]
    );
}
