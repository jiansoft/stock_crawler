//! 配股稀釋倍數的測試（臨時資料庫）。

use super::*;
use jiff::civil::date;
use rust_decimal_macros::dec;

const REFLECTED: &str = "79979A";
const PENDING: &str = "79979B";
const TWICE: &str = "79979C";
const SMALL: &str = "79979D";

async fn cleanup() {
    for sql in [
        "DELETE FROM dividend WHERE security_code LIKE '79979%'",
        "DELETE FROM financial_statement WHERE security_code LIKE '79979%'",
    ] {
        sqlx::query(sql)
            .execute(database::get_connection())
            .await
            .expect("清除測試資料");
    }
}

async fn dividend(symbol: &str, quarter: &str, stock: Decimal, ex_date: &str) {
    sqlx::query(
        r#"INSERT INTO dividend (security_code, year, year_of_dividend, quarter, stock_dividend, "ex-dividend_date2")
           VALUES ($1, 1995, 1994, $2, $3, $4)"#,
    )
    .bind(symbol)
    .bind(quarter)
    .bind(stock)
    .bind(ex_date)
    .execute(database::get_connection())
    .await
    .expect("插入股利");
}

async fn report(symbol: &str, quarter: &str, net_asset_value: Decimal) {
    sqlx::query(
        "INSERT INTO financial_statement (security_code, year, quarter, net_asset_value_per_share)
         VALUES ($1, 1995, $2, $3)",
    )
    .bind(symbol)
    .bind(quarter)
    .bind(net_asset_value)
    .execute(database::get_connection())
    .await
    .expect("插入季報");
}

/// 最新季報的季底早於除權日（＋15 天）才列出；同一除權日的年度合計列不重複計，多次除權相乘；
/// 配股不到 0.5 元、還沒除權、日期未公布的都不列。
#[tokio::test]
#[cfg_attr(
    not(feature = "integration-tests"),
    ignore = "需要外部服務（PostgreSQL），請加 --features integration-tests 執行"
)]
async fn dilutions_until_reported_quarter_reflects_new_shares() {
    dotenvy::dotenv().ok();
    if database::ping().await.is_err() {
        println!("跳過 dilutions_until_reported_quarter_reflects_new_shares：無資料庫連接");
        return;
    }
    cleanup().await;
    for symbol in [REFLECTED, PENDING, TWICE, SMALL] {
        report(symbol, "Q2", dec!(20)).await;
        // 沒有每股淨值的季報不算。
        report(symbol, "Q4", Decimal::ZERO).await;
    }
    // 季底 6/30 已在除權日 15 天以後。
    dividend(REFLECTED, "", dec!(5), "1995-06-15").await;
    // 6/30 只隔 10 天，還沒反映；年度合計列同日不重複計。
    dividend(PENDING, "H1", dec!(2.5), "1995-06-20").await;
    dividend(PENDING, "", dec!(2.5), "1995-06-20").await;
    dividend(TWICE, "H1", dec!(1), "1995-07-10").await;
    dividend(TWICE, "H2", dec!(10), "1995-08-10").await;
    dividend(TWICE, "Q3", dec!(10), "1995-12-10").await;
    dividend(TWICE, "Q4", dec!(10), "尚未公布").await;
    dividend(SMALL, "", dec!(0.4), "1995-08-10").await;

    let before_second = fetch_dilutions(date(1995, 8, 9)).await;
    let dilutions = fetch_dilutions(date(1995, 8, 31)).await;
    report(PENDING, "Q3", dec!(16)).await;
    let reported = fetch_dilutions(date(1995, 11, 15)).await;
    cleanup().await;

    assert_eq!(
        before_second.expect("查詢成功").get(TWICE),
        Some(&dec!(1.1))
    );
    let dilutions = dilutions.expect("查詢成功");
    assert_eq!(dilutions.get(REFLECTED), None);
    assert_eq!(dilutions.get(PENDING), Some(&dec!(1.25)));
    assert_eq!(dilutions.get(TWICE), Some(&dec!(2.2)));
    assert_eq!(dilutions.get(SMALL), None);
    assert_eq!(reported.expect("查詢成功").get(PENDING), None);
}
