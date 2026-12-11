//! 日線衍生計算的測試。

use super::*;
use crate::core::util::datetime::ymd;
use crate::domain::quote::test_double::CountingQuoteRepository;
use jiff::civil::date;
use rust_decimal_macros::dec;

fn quote(date: u32, high: Decimal, low: Decimal, pbr: Decimal) -> DomainDailyQuote {
    DomainDailyQuote {
        date: ymd(2026, 5, date).expect("日期應合法"),
        highest_price: high,
        lowest_price: low,
        price_to_book_ratio: pbr,
        ..Default::default()
    }
}

/// 淨值比：配股稀釋後的每股淨值才是分母；沒有收盤或每股淨值時為 0。
#[test]
fn price_to_book_dilutes_book_value() {
    assert_eq!(price_to_book(dec!(100), dec!(50), Decimal::ONE), dec!(2));
    // 配股 10 元、股價減半，每股淨值也要減半，淨值比不變。
    assert_eq!(price_to_book(dec!(50), dec!(50), dec!(2)), dec!(2));
    assert_eq!(
        price_to_book(Decimal::ZERO, dec!(50), dec!(2)),
        Decimal::ZERO
    );
    assert_eq!(
        price_to_book(dec!(50), Decimal::ZERO, dec!(2)),
        Decimal::ZERO
    );
}

/// 淨值比是 0（ETF）時，價格新高、新低仍要記錄，淨值比欄位不動。
#[test]
fn update_qhr_fields_records_prices_without_price_to_book() {
    let mut qhr = QuoteHistoryRecord::new("0050".to_string());
    update_qhr_fields(&mut qhr, &quote(4, dec!(14.74), dec!(10.75), Decimal::ZERO));
    update_qhr_fields(&mut qhr, &quote(26, dec!(16.63), dec!(11), Decimal::ZERO));

    assert_eq!(qhr.maximum_price, dec!(16.63));
    assert_eq!(qhr.maximum_price_date_on.to_string(), "2026-05-26");
    assert_eq!(qhr.minimum_price, dec!(10.75));
    assert_eq!(qhr.minimum_price_date_on.to_string(), "2026-05-04");
    assert_eq!(qhr.maximum_price_to_book_ratio, Decimal::ZERO);
    assert_eq!(qhr.minimum_price_to_book_ratio, Decimal::ZERO);
}

/// 無成交（最低價 0）不算新低；淨值比照常更新極值。
#[test]
fn update_qhr_fields_ignores_zero_lows() {
    let mut qhr = QuoteHistoryRecord::new("2330".to_string());
    update_qhr_fields(&mut qhr, &quote(4, dec!(100), dec!(90), dec!(2.5)));
    update_qhr_fields(
        &mut qhr,
        &quote(5, Decimal::ZERO, Decimal::ZERO, Decimal::ZERO),
    );
    update_qhr_fields(&mut qhr, &quote(6, dec!(95), dec!(91), dec!(2.1)));

    assert_eq!(qhr.minimum_price, dec!(90));
    assert_eq!(qhr.maximum_price_to_book_ratio, dec!(2.5));
    assert_eq!(qhr.minimum_price_to_book_ratio, dec!(2.1));
}

/// 代號依批次大小切開，每批都從同一個起始日重算，更新列數累加。
#[tokio::test]
async fn recalculate_moving_averages_splits_symbols_into_batches() {
    let repository = CountingQuoteRepository::default();
    let symbols: Vec<String> = (0..RECALCULATE_BATCH + 1)
        .map(|i| format!("{:04}", 1000 + i))
        .collect();
    let from = date(2019, 7, 1);

    let updated = recalculate_moving_averages(&repository, &symbols, from)
        .await
        .expect("重算應成功");

    let calls = repository.recalculated();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].0.len(), RECALCULATE_BATCH);
    assert_eq!(calls[1].0, vec![symbols[RECALCULATE_BATCH].clone()]);
    assert!(calls.iter().all(|(_, date)| *date == from));
    assert_eq!(repository.rebuilt_extremes(), symbols);
    // 假倉儲每檔回報一列。
    assert_eq!(updated, symbols.len() as u64);
}

/// 沒有代號就不碰資料庫。
#[tokio::test]
async fn recalculate_moving_averages_skips_an_empty_list() {
    let repository = CountingQuoteRepository::default();
    let from = date(2019, 7, 1);

    let updated = recalculate_moving_averages(&repository, &[], from)
        .await
        .expect("空清單應成功");

    assert_eq!(updated, 0);
    assert!(repository.recalculated().is_empty());
}

#[tokio::test]
#[cfg_attr(
    not(feature = "integration-tests"),
    ignore = "需要外部服務（PostgreSQL/Redis），請加 --features integration-tests 執行"
)]
async fn test_calculate_moving_average() {
    dotenvy::dotenv().ok();
    SHARE.load().await;
    tracing::debug!("開始 calculate_moving_average");
    let date = ymd(2026, 2, 26);
    match calculate_moving_average(date.unwrap()).await {
        Ok(_) => {
            tracing::debug!("calculate_moving_average() 完成");
        }
        Err(why) => {
            tracing::debug!("Failed to calculate_moving_average because {:?}", why);
        }
    }

    tracing::debug!("結束 calculate_moving_average");
}

const DILUTED: &str = "79979N";
const PLAIN: &str = "79979O";
const UNKNOWN: &str = "79979R";

async fn cleanup_price_to_book() {
    for sql in [
        r#"DELETE FROM "DailyQuotes" WHERE stock_symbol = ANY($1)"#,
        "DELETE FROM quote_history_record WHERE security_code = ANY($1)",
        "DELETE FROM dividend WHERE security_code = ANY($1)",
        "DELETE FROM financial_statement WHERE security_code = ANY($1)",
    ] {
        sqlx::query(sql)
            .bind([DILUTED, PLAIN, UNKNOWN])
            .execute(crate::infra::database::get_connection())
            .await
            .expect("清除測試資料");
    }
    for symbol in [DILUTED, PLAIN, UNKNOWN] {
        SHARE.stocks.write().expect("stocks 快取").remove(symbol);
        SHARE
            .quote_history_records
            .write()
            .expect("歷史極值快取")
            .remove(symbol);
    }
}

/// 每日收盤計算：配股除權、季報還沒反映新股本的股票淨值比乘上稀釋倍數，其餘照原本的每股淨值；
/// 不在股票主檔快取的代號為 0。
#[tokio::test]
#[cfg_attr(
    not(feature = "integration-tests"),
    ignore = "需要外部服務（PostgreSQL），請加 --features integration-tests 執行"
)]
async fn calculate_moving_average_writes_diluted_price_to_book() {
    dotenvy::dotenv().ok();
    if crate::infra::database::ping().await.is_err() {
        println!("跳過 calculate_moving_average_writes_diluted_price_to_book：無資料庫連接");
        return;
    }
    let pool = crate::infra::database::get_connection();
    cleanup_price_to_book().await;
    for symbol in [DILUTED, PLAIN] {
        let mut stock = crate::domain::registry::entity::Stock::register(
            symbol.to_owned(),
            "測試".to_owned(),
            2,
            1,
        );
        stock.update_net_asset_value(dec!(50));
        SHARE
            .stocks
            .write()
            .expect("stocks 快取")
            .insert(symbol.to_owned(), stock);
    }
    sqlx::query(
        r#"INSERT INTO "DailyQuotes" ("Date", stock_symbol, year, month, day, "OpeningPrice", "HighestPrice", "LowestPrice", "ClosingPrice")
           SELECT '1995-09-05', symbol, 1995, 9, 5, 100, 100, 100, 100 FROM unnest($1::text[]) AS symbol"#,
    )
    .bind([DILUTED, PLAIN, UNKNOWN])
    .execute(pool)
    .await
    .expect("插入日線");
    // 8/10 除權配股 10 元（股數變兩倍），最新季報是 6/30。
    sqlx::query(
        r#"INSERT INTO dividend (security_code, year, year_of_dividend, quarter, stock_dividend, "ex-dividend_date2")
           VALUES ($1, 1995, 1994, '', 10, '1995-08-10')"#,
    )
    .bind(DILUTED)
    .execute(pool)
    .await
    .expect("插入股利");
    sqlx::query(
        "INSERT INTO financial_statement (security_code, year, quarter, net_asset_value_per_share)
         VALUES ($1, 1995, 'Q2', 50)",
    )
    .bind(DILUTED)
    .execute(pool)
    .await
    .expect("插入季報");

    let result = calculate_moving_average(date(1995, 9, 5)).await;
    let ratios: Vec<(String, Decimal)> = sqlx::query_as(
        r#"SELECT stock_symbol, "price-to-book_ratio" FROM "DailyQuotes"
           WHERE "Date" = '1995-09-05' AND stock_symbol = ANY($1) ORDER BY stock_symbol"#,
    )
    .bind([DILUTED, PLAIN, UNKNOWN])
    .fetch_all(pool)
    .await
    .expect("讀回淨值比");
    cleanup_price_to_book().await;

    result.expect("計算成功");
    assert_eq!(
        ratios,
        [(DILUTED, dec!(4)), (PLAIN, dec!(2)), (UNKNOWN, dec!(0))]
            .map(|(symbol, ratio)| (symbol.to_owned(), ratio))
    );
}
