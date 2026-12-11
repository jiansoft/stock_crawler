//! 官方股價淨值比核對的測試。

use rust_decimal_macros::dec;

use super::*;
use jiff::civil::date;

const DAY: Date = date(2026, 12, 11);

fn official(symbol: &str, pb: Option<Decimal>) -> OfficialRatio {
    OfficialRatio {
        stock_symbol: symbol.to_owned(),
        price_earning_ratio: None,
        price_to_book_ratio: pb,
    }
}

fn ratios<const N: usize>(rows: [(&str, Decimal); N]) -> HashMap<String, Decimal> {
    rows.into_iter()
        .map(|(symbol, ratio)| (symbol.to_owned(), ratio))
        .collect()
}

/// 差異超過 10% 的由大到小列出；捨入誤差、配股未反映、任一邊沒有值的不列。
#[test]
fn deviations_are_listed_from_the_largest() {
    let rows = [
        official("79979A", Some(dec!(4.35))),
        official("79979B", Some(dec!(2.15))),
        official("79979C", Some(dec!(2.00))),
        official("79979D", Some(dec!(0.13))),
        official("79979E", Some(dec!(10.00))),
        official("79979F", None),
        official("79979G", Some(dec!(1.00))),
        official("79979H", Some(Decimal::ZERO)),
    ];
    let ours = ratios([
        ("79979A", dec!(1.906)),
        ("79979B", dec!(3.012)),
        ("79979C", dec!(2.19)),
        ("79979D", dec!(0.155)),
        ("79979E", dec!(5.00)),
        ("79979F", dec!(1.00)),
        ("79979H", dec!(1.00)),
    ]);
    let diluted = ratios([("79979E", dec!(2))]);
    assert_eq!(
        deviation_problems(DAY, &rows, &ours, &diluted),
        [
            "2026-12-11 有 2 檔與官方差 10% 以上（請核對最近一季每股淨值）：79979A 1.91（官方 4.35）、79979B 3.01（官方 2.15）"
        ]
    );
}

/// 全部相符沒有問題；官方整天沒有資料要列出；超過 10 檔只計數。
#[test]
fn deviations_handle_empty_and_many_rows() {
    let none = HashMap::new();
    assert!(
        deviation_problems(
            DAY,
            &[official("79979A", Some(dec!(1)))],
            &ratios([("79979A", dec!(1))]),
            &none
        )
        .is_empty()
    );
    assert_eq!(
        deviation_problems(DAY, &[], &none, &none),
        ["2026-12-11 抓不到官方淨值比"]
    );
    let rows: Vec<OfficialRatio> = (0..12)
        .map(|i| official(&format!("7997{i}"), Some(dec!(1))))
        .collect();
    let ours = rows
        .iter()
        .map(|row| (row.stock_symbol.clone(), dec!(2)))
        .collect();
    let problems = deviation_problems(DAY, &rows, &ours, &none);
    assert!(
        problems[0].contains("有 12 檔") && problems[0].ends_with('…'),
        "{problems:?}"
    );
}

/// 沒有交易日可核對、抓取失敗都列為問題。
#[tokio::test]
async fn check_reports_missing_day_and_fetch_failure() {
    let fail = |_, _| async { Err(anyhow::anyhow!("HTTP 404")) };
    let check = official_ratio_check(None, fail).await;
    assert_eq!(check.name, "官方淨值比核對");
    assert_eq!(check.problems, ["近期沒有交易日可核對"]);
    let check = official_ratio_check(Some(DAY), fail).await;
    assert_eq!(check.problems, ["核對失敗，見 warn 日誌"]);
}

/// 兩個市場的官方值合併後與當天日線比對。
#[tokio::test]
#[cfg_attr(not(feature = "integration-tests"), ignore = "需要隔離 PostgreSQL")]
async fn check_compares_both_markets_with_daily_quotes() {
    dotenvy::dotenv().ok();
    let pool = crate::infra::database::get_connection();
    let day = date(1996, 5, 6);
    const SYMBOLS: [&str; 2] = ["79979PL", "79979PO"];
    let cleanup = || async {
        sqlx::query(r#"DELETE FROM "DailyQuotes" WHERE stock_symbol = ANY($1)"#)
            .bind(&SYMBOLS[..])
            .execute(pool)
            .await
            .expect("清除測試日線");
    };
    cleanup().await;
    sqlx::query(
        r#"INSERT INTO "DailyQuotes" ("Date", stock_symbol, "ClosingPrice", "TradingVolume", "price-to-book_ratio")
           SELECT '1996-05-06', symbol, 50, 1000, 2 FROM unnest($1::text[]) AS symbol"#,
    )
    .bind(&SYMBOLS[..])
    .execute(pool)
    .await
    .expect("種入日線");

    let check = official_ratio_check(Some(day), |market, _| async move {
        Ok(vec![match market {
            Market::Listed => official(SYMBOLS[0], Some(dec!(1))),
            Market::Otc => official(SYMBOLS[1], Some(dec!(4))),
        }])
    })
    .await;
    cleanup().await;
    assert_eq!(
        check.problems,
        [
            "1996-05-06 有 2 檔與官方差 10% 以上（請核對最近一季每股淨值）：79979PL 2.00（官方 1）、79979PO 2.00（官方 4）"
        ]
    );
}
