//! `PgFinancialRepository` 的整合測試：以假代號走一輪寫入、讀回與彙總。

use crate::core::util::datetime::TaipeiDateTime;
use rust_decimal_macros::dec;

use super::*;
use crate::infra::database;

/// 假代號；測試結束會清掉所有寫入的列。
const SYMBOL: &str = "79979FR";
/// 固定的歷史年度，不使用今天的日期當資料日期。
const YEAR: i32 = 2020;

async fn cleanup() {
    let pool = database::get_connection();
    for sql in [
        "DELETE FROM financial_statement WHERE security_code = $1",
        "DELETE FROM balance_sheet WHERE stock_symbol = $1",
        "DELETE FROM income_statement WHERE stock_symbol = $1",
        r#"DELETE FROM "Revenue" WHERE "SecurityCode" = $1"#,
        r#"DELETE FROM "DailyQuotes" WHERE stock_symbol = $1"#,
        "DELETE FROM quote_history_record WHERE security_code = $1",
        "DELETE FROM daily_pb_percentile WHERE stock_symbol = $1",
        "DELETE FROM stocks WHERE stock_symbol = $1",
    ] {
        let _ = sqlx::query(sql).bind(SYMBOL).execute(pool).await;
    }
}

/// 一季財報；除了指定的 EPS，其餘欄位給非零值，避免被當成「ROE／ROA 為零」。
fn statement(quarter: &str, eps: Decimal) -> DomainFinancialStatement {
    DomainFinancialStatement {
        serial: 0,
        security_code: SYMBOL.to_owned(),
        year: i64::from(YEAR),
        quarter: quarter.to_owned(),
        gross_profit: dec!(40),
        operating_profit_margin: dec!(20),
        pre_tax_income: dec!(21),
        net_income: dec!(18),
        net_asset_value_per_share: dec!(30),
        sales_per_share: dec!(12),
        earnings_per_share: eps,
        profit_before_tax: dec!(1.8),
        return_on_equity: dec!(5),
        return_on_assets: dec!(3),
        created_time: TaipeiDateTime::now(),
        updated_time: TaipeiDateTime::now(),
    }
}

/// 年度是否在「缺年報」清單裡。
async fn missing_annual(repo: &PgFinancialRepository) -> bool {
    repo.fetch_without_annual_statements(YEAR)
        .await
        .expect("fetch_without_annual_statements")
        .iter()
        .any(|s| s.security_code == SYMBOL && s.year == i64::from(YEAR))
}

/// Q1 的 ROE 是否被列為零。
async fn q1_has_zero_roe(repo: &PgFinancialRepository) -> bool {
    repo.fetch_roe_or_roa_equal_to_zero(Some(YEAR), Some(Quarter::Q1))
        .await
        .expect("fetch_roe_or_roa_equal_to_zero")
        .iter()
        .any(|s| s.security_code == SYMBOL)
}

#[tokio::test]
#[cfg_attr(
    not(feature = "integration-tests"),
    ignore = "需要外部服務（PostgreSQL），請加 --features integration-tests 執行"
)]
async fn financial_statements_round_trip_through_repository() {
    dotenvy::dotenv().ok();
    if database::ping().await.is_err() {
        println!("跳過 financial_statements_round_trip_through_repository：無資料庫連接");
        return;
    }
    cleanup().await;
    sqlx::query(
        r#"INSERT INTO stocks ("SecurityCode", "Name", stock_symbol, stock_exchange_market_id, "SuspendListing") VALUES ($1, '財報測試', $1, 2, false)"#,
    )
    .bind(SYMBOL)
    .execute(database::get_connection())
    .await
    .expect("種入股票主檔");
    let repo = PgFinancialRepository::new();

    // Q1 單筆寫入（ROE 先是 0），Q2、Q3 批次寫入，Q4 只寫 EPS。
    let mut q1 = statement("Q1", dec!(1.5));
    q1.return_on_equity = Decimal::ZERO;
    repo.save_financial_statement(&q1).await.expect("save Q1");
    repo.batch_save_financial_statements(&[statement("Q2", dec!(2)), statement("Q3", dec!(2.5))])
        .await
        .expect("batch save Q2/Q3");
    repo.save_earnings_per_share(&statement("Q4", dec!(3)))
        .await
        .expect("save Q4 EPS");

    let cumulative = repo
        .fetch_cumulative_eps(SYMBOL, YEAR, vec![Quarter::Q1, Quarter::Q2, Quarter::Q3])
        .await
        .expect("fetch_cumulative_eps");
    assert_eq!(cumulative, dec!(6));

    // ROE 為零會被列出；更新後就不再出現。
    assert!(q1_has_zero_roe(&repo).await);
    let mut fixed = q1.clone();
    fixed.return_on_equity = dec!(4.5);
    fixed.return_on_assets = dec!(2.5);
    repo.update_statement_roe_roa(&fixed)
        .await
        .expect("update_statement_roe_roa");
    assert!(!q1_has_zero_roe(&repo).await);

    // 還沒有年報時列在缺年報清單；補寫年度 EPS 後讀得到年報、也不再缺。
    assert!(missing_annual(&repo).await);
    repo.save_annual_eps(&statement("", dec!(9)))
        .await
        .expect("save_annual_eps");
    let annual = repo
        .fetch_annual_statements(YEAR)
        .await
        .expect("fetch_annual_statements")
        .into_iter()
        .find(|s| s.security_code == SYMBOL)
        .expect("應讀到補寫的年報");
    assert_eq!(annual.earnings_per_share, dec!(9));
    assert_eq!(annual.quarter, "");
    assert!(!missing_annual(&repo).await);

    cleanup().await;
}

#[tokio::test]
#[cfg_attr(
    not(feature = "integration-tests"),
    ignore = "需要外部服務（PostgreSQL），請加 --features integration-tests 執行"
)]
async fn repair_lagging_per_share_only_fixes_rows_copied_from_previous_quarter() {
    dotenvy::dotenv().ok();
    if database::ping().await.is_err() {
        println!(
            "跳過 repair_lagging_per_share_only_fixes_rows_copied_from_previous_quarter：無資料庫連接"
        );
        return;
    }
    cleanup().await;
    let repo = PgFinancialRepository::new();
    // Q2 的每股淨值與 EPS 都和 Q1 相同（誤植）；Q3 只有每股淨值相同，EPS 已是官方值。
    let lagging = |quarter: &str, eps: Decimal| DomainFinancialStatement {
        net_asset_value_per_share: dec!(30),
        ..statement(quarter, eps)
    };
    repo.batch_save_financial_statements(&[
        lagging("Q1", dec!(2)),
        lagging("Q2", dec!(2)),
        lagging("Q3", dec!(3)),
    ])
    .await
    .expect("種入季報");
    for (quarter, eps, book_value) in [
        ("Q2", dec!(2.4), dec!(28)),
        ("Q3", dec!(9), dec!(27)),
        ("Q4", dec!(9), dec!(26)),
    ] {
        sqlx::query(
            "INSERT INTO balance_sheet (stock_symbol, fiscal_year, period_type, quarter, book_value_per_share)
             VALUES ($1, $2, 'single', $3, $4)",
        )
        .bind(SYMBOL)
        .bind(YEAR)
        .bind(quarter)
        .bind(book_value)
        .execute(database::get_connection())
        .await
        .expect("種入資產負債表");
        sqlx::query(
            "INSERT INTO income_statement (stock_symbol, fiscal_year, period_type, quarter, eps)
             VALUES ($1, $2, 'single', $3, $4)",
        )
        .bind(SYMBOL)
        .bind(YEAR)
        .bind(quarter)
        .bind(eps)
        .execute(database::get_connection())
        .await
        .expect("種入損益表");
    }

    // 由後往前校正，Q3 判斷時 Q2 還是誤植值。
    let mut repaired = Vec::new();
    for quarter in [Quarter::Q4, Quarter::Q3, Quarter::Q2, Quarter::Q2] {
        repaired.push(
            repo.repair_lagging_per_share(YEAR, quarter)
                .await
                .expect("repair_lagging_per_share"),
        );
    }
    let mut values = Vec::new();
    for quarter in [Quarter::Q2, Quarter::Q3] {
        let row = repo
            .fetch_quarterly_statements(YEAR, quarter)
            .await
            .expect("fetch_quarterly_statements")
            .into_iter()
            .find(|fs| fs.security_code == SYMBOL)
            .expect("讀回季報");
        values.push((row.net_asset_value_per_share, row.earnings_per_share));
    }
    cleanup().await;

    assert_eq!(repaired, [0, 1, 1, 0], "Q4 沒有季報；校正過的列不再命中");
    assert_eq!(values, [(dec!(28), dec!(2.4)), (dec!(27), dec!(3))]);
}

#[tokio::test]
#[cfg_attr(
    not(feature = "integration-tests"),
    ignore = "需要外部服務（PostgreSQL），請加 --features integration-tests 執行"
)]
async fn repair_lagging_per_share_refreshes_price_to_book() {
    dotenvy::dotenv().ok();
    if database::ping().await.is_err() {
        println!("跳過 repair_lagging_per_share_refreshes_price_to_book：無資料庫連接");
        return;
    }
    cleanup().await;
    let pool = database::get_connection();
    let repo = PgFinancialRepository::new();
    // Q2 每股淨值停在 Q1 的 20、Yahoo 是 25；Q2 季報 2020-08-14 寫入。
    let book_value = |quarter: &str| DomainFinancialStatement {
        net_asset_value_per_share: dec!(20),
        ..statement(quarter, dec!(1))
    };
    repo.batch_save_financial_statements(&[book_value("Q1"), book_value("Q2")])
        .await
        .expect("種入季報");
    for sql in [
        "UPDATE financial_statement SET created_time = '2020-08-14' WHERE security_code = $1 AND quarter = 'Q2'",
        "INSERT INTO balance_sheet (stock_symbol, fiscal_year, period_type, quarter, book_value_per_share)
         VALUES ($1, 2020, 'single', 'Q2', 25)",
        // 08-01 在 Q2 季報公布前（用 Q1 淨值是對的）；08-20 用了停在前一季的 20；08-21 是官方值、不是收盤 ÷ 20。
        r#"INSERT INTO "DailyQuotes" ("Date", stock_symbol, "ClosingPrice", "TradingVolume", "price-to-book_ratio")
           VALUES ('2020-08-01', $1, 50, 1000, 2.5), ('2020-08-20', $1, 50, 1000, 2.5),
                  ('2020-08-21', $1, 62, 1000, 2.9)"#,
        r#"INSERT INTO quote_history_record (security_code, maximum_price, maximum_price_date_on, minimum_price,
               minimum_price_date_on, "maximum_price-to-book_ratio", "maximum_price-to-book_ratio_date_on",
               "minimum_price-to-book_ratio", "minimum_price-to-book_ratio_date_on")
           VALUES ($1, 62, '2020-08-21', 50, '2020-08-01', 2.9, '2020-08-21', 2.0, '2020-08-20')"#,
        "INSERT INTO daily_pb_percentile (date, stock_symbol, pb, pb_percentile, samples)
         VALUES ('2020-08-20', $1, 2.5, 50, 500)",
    ] {
        sqlx::query(sql)
            .bind(SYMBOL)
            .execute(pool)
            .await
            .expect("種入測試資料");
    }

    let repaired = repo
        .repair_lagging_per_share(YEAR, Quarter::Q2)
        .await
        .expect("repair_lagging_per_share");
    let ratios: Vec<(String, Decimal)> = sqlx::query_as(
        r#"SELECT "Date"::text, "price-to-book_ratio" FROM "DailyQuotes" WHERE stock_symbol = $1 ORDER BY "Date""#,
    )
    .bind(SYMBOL)
    .fetch_all(pool)
    .await
    .expect("讀回日線");
    let lowest: (Decimal, String) = sqlx::query_as(
        r#"SELECT "minimum_price-to-book_ratio", "minimum_price-to-book_ratio_date_on"::text
           FROM quote_history_record WHERE security_code = $1"#,
    )
    .bind(SYMBOL)
    .fetch_one(pool)
    .await
    .expect("讀回歷史紀錄");
    let percentiles: i64 =
        sqlx::query_scalar("SELECT count(*) FROM daily_pb_percentile WHERE stock_symbol = $1")
            .bind(SYMBOL)
            .fetch_one(pool)
            .await
            .expect("讀回淨值比分位");
    cleanup().await;

    assert_eq!(repaired, 1);
    assert_eq!(
        ratios,
        [
            ("2020-08-01".to_string(), dec!(2.5)),
            ("2020-08-20".to_string(), dec!(2.0)),
            ("2020-08-21".to_string(), dec!(2.9)),
        ],
        "只改公布後、等於收盤 ÷ 舊淨值的那天：50 ÷ 25 = 2.0"
    );
    assert_eq!(
        lowest,
        (dec!(2.0), "2020-08-20".to_string()),
        "最低紀錄日落在修正期間，以重算後的日線重找"
    );
    assert_eq!(
        percentiles, 0,
        "修正期間起的分位重算；樣本不足 480 筆不寫入"
    );
}

#[tokio::test]
#[cfg_attr(
    not(feature = "integration-tests"),
    ignore = "需要外部服務（PostgreSQL），請加 --features integration-tests 執行"
)]
async fn repair_lagging_per_share_skips_zero_book_values() {
    dotenvy::dotenv().ok();
    if database::ping().await.is_err() {
        println!("跳過 repair_lagging_per_share_skips_zero_book_values：無資料庫連接");
        return;
    }
    cleanup().await;
    let repo = PgFinancialRepository::new();
    // Q1、Q2 每股淨值都是 0、EPS 剛好相同（官方值）；Yahoo 的 Q2 EPS 是 0。
    let zero_book = |quarter: &str| DomainFinancialStatement {
        net_asset_value_per_share: Decimal::ZERO,
        ..statement(quarter, dec!(1.17))
    };
    repo.batch_save_financial_statements(&[zero_book("Q1"), zero_book("Q2")])
        .await
        .expect("種入季報");
    sqlx::query(
        "INSERT INTO balance_sheet (stock_symbol, fiscal_year, period_type, quarter, book_value_per_share)
         VALUES ($1, $2, 'single', 'Q2', 12.79)",
    )
    .bind(SYMBOL)
    .bind(YEAR)
    .execute(database::get_connection())
    .await
    .expect("種入資產負債表");
    sqlx::query(
        "INSERT INTO income_statement (stock_symbol, fiscal_year, period_type, quarter, eps)
         VALUES ($1, $2, 'single', 'Q2', 0)",
    )
    .bind(SYMBOL)
    .bind(YEAR)
    .execute(database::get_connection())
    .await
    .expect("種入損益表");

    let repaired = repo
        .repair_lagging_per_share(YEAR, Quarter::Q2)
        .await
        .expect("repair_lagging_per_share");
    let filled = repo
        .fill_zero_from_yahoo(YEAR, Some(Quarter::Q2))
        .await
        .expect("fill_zero_from_yahoo");
    let row = repo
        .fetch_quarterly_statements(YEAR, Quarter::Q2)
        .await
        .expect("fetch_quarterly_statements")
        .into_iter()
        .find(|fs| fs.security_code == SYMBOL)
        .expect("讀回季報");
    cleanup().await;

    assert_eq!(
        (repaired, filled),
        (0, 1),
        "淨值為 0 不算停在前一季，交給補 0"
    );
    assert_eq!(
        (row.net_asset_value_per_share, row.earnings_per_share),
        (dec!(12.79), dec!(1.17)),
        "只補每股淨值，官方 EPS 不被 Yahoo 的 0 蓋掉"
    );
}

/// 種入一列 Yahoo 損益表（金額為千元、每股為元）。
async fn seed_income(period_type: &str, quarter: &str, amounts: [i64; 5], per_share: [Decimal; 2]) {
    let [revenue, gross, operating, pre_tax, net] = amounts;
    sqlx::query(
        "INSERT INTO income_statement (stock_symbol, fiscal_year, period_type, quarter, revenue, gross_profit,
             operating_profit, profit_before_tax, net_income, revenue_per_share, profit_before_tax_per_share)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
    )
    .bind(SYMBOL)
    .bind(YEAR)
    .bind(period_type)
    .bind(quarter)
    .bind(revenue)
    .bind(gross)
    .bind(operating)
    .bind(pre_tax)
    .bind(net)
    .bind(per_share[0])
    .bind(per_share[1])
    .execute(database::get_connection())
    .await
    .expect("種入損益表");
}

/// 讀回指定期別的（毛利率, 營益率, 稅前淨利率, 稅後淨利率, 每股營收, 每股稅前盈餘, 每股淨值）。
async fn ratios(
    quarter: &str,
) -> (
    Decimal,
    Decimal,
    Decimal,
    Decimal,
    Decimal,
    Decimal,
    Decimal,
) {
    sqlx::query_as(
        r#"SELECT gross_profit, operating_profit_margin, "pre-tax_income", net_income, sales_per_share,
                  profit_before_tax, net_asset_value_per_share
           FROM financial_statement WHERE security_code = $1 AND "year" = $2 AND quarter = $3"#,
    )
    .bind(SYMBOL)
    .bind(i64::from(YEAR))
    .bind(quarter)
    .fetch_one(database::get_connection())
    .await
    .expect("讀回財報")
}

#[tokio::test]
#[cfg_attr(
    not(feature = "integration-tests"),
    ignore = "需要外部服務（PostgreSQL），請加 --features integration-tests 執行"
)]
async fn fill_zero_from_yahoo_uses_q4_book_value_for_annual_rows() {
    dotenvy::dotenv().ok();
    if database::ping().await.is_err() {
        println!("跳過 fill_zero_from_yahoo_uses_q4_book_value_for_annual_rows：無資料庫連接");
        return;
    }
    cleanup().await;
    let repo = PgFinancialRepository::new();
    // 沒有任何 Yahoo 報表：年報每股淨值是 0、Q4 季報有官方值。
    repo.batch_save_financial_statements(&[
        DomainFinancialStatement {
            net_asset_value_per_share: Decimal::ZERO,
            ..statement("", dec!(2))
        },
        DomainFinancialStatement {
            net_asset_value_per_share: dec!(27.35),
            ..statement("Q4", dec!(0.5))
        },
    ])
    .await
    .expect("種入年報與 Q4 季報");

    let annual_filled = repo
        .fill_zero_from_yahoo(YEAR, None)
        .await
        .expect("fill_zero_from_yahoo 年報");
    let quarter_filled = repo
        .fill_zero_from_yahoo(YEAR, Some(Quarter::Q4))
        .await
        .expect("fill_zero_from_yahoo Q4");
    let annual = ratios("").await;
    cleanup().await;

    assert_eq!(
        (annual_filled, quarter_filled),
        (1, 0),
        "年報沿用 Q4 季報；季報本身沒有後備"
    );
    assert_eq!(annual.6, dec!(27.35), "年底淨值就是 Q4 季底淨值");
}

#[tokio::test]
#[cfg_attr(
    not(feature = "integration-tests"),
    ignore = "需要外部服務（PostgreSQL），請加 --features integration-tests 執行"
)]
async fn fill_zero_from_yahoo_only_fills_zero_fields() {
    dotenvy::dotenv().ok();
    if database::ping().await.is_err() {
        println!("跳過 fill_zero_from_yahoo_only_fills_zero_fields：無資料庫連接");
        return;
    }
    cleanup().await;
    let repo = PgFinancialRepository::new();
    // Q1 的毛利率、稅後淨利率、每股營收、每股稅前盈餘、每股淨值是 0；營益率、稅前淨利率已有官方值。
    let zeros = |quarter: &str| DomainFinancialStatement {
        gross_profit: Decimal::ZERO,
        net_income: Decimal::ZERO,
        sales_per_share: Decimal::ZERO,
        profit_before_tax: Decimal::ZERO,
        net_asset_value_per_share: Decimal::ZERO,
        ..statement(quarter, dec!(2))
    };
    repo.batch_save_financial_statements(&[zeros("Q1"), zeros("")])
        .await
        .expect("種入季報與年報");
    seed_income(
        "single",
        "Q1",
        [1000, 400, 150, 210, 180],
        [dec!(12.5), dec!(2.1)],
    )
    .await;
    seed_income(
        "annual",
        "A",
        [4000, 1700, 600, 800, 700],
        [dec!(50), dec!(8)],
    )
    .await;
    for (quarter, book_value) in [("Q1", dec!(31)), ("Q4", dec!(33))] {
        sqlx::query(
            "INSERT INTO balance_sheet (stock_symbol, fiscal_year, period_type, quarter, book_value_per_share)
             VALUES ($1, $2, 'single', $3, $4)",
        )
        .bind(SYMBOL)
        .bind(YEAR)
        .bind(quarter)
        .bind(book_value)
        .execute(database::get_connection())
        .await
        .expect("種入資產負債表");
    }

    let mut filled = Vec::new();
    for quarter in [
        Some(Quarter::Q1),
        Some(Quarter::Q1),
        None,
        Some(Quarter::Q2),
    ] {
        filled.push(
            repo.fill_zero_from_yahoo(YEAR, quarter)
                .await
                .expect("fill_zero_from_yahoo"),
        );
    }
    let quarterly = ratios("Q1").await;
    let annual = ratios("").await;

    // 再以 Yahoo 基本資料頁的形式（三欄為 0）批次寫入：毛利率照新值，三欄保留原值。
    repo.batch_save_financial_statements(&[DomainFinancialStatement {
        gross_profit: dec!(41),
        ..zeros("Q1")
    }])
    .await
    .expect("再次寫入 Q1");
    let rewritten = ratios("Q1").await;
    cleanup().await;

    assert_eq!(filled, [1, 0, 1, 0], "已補過的列與沒有季報的季別不再更新");
    assert_eq!(
        quarterly,
        (
            dec!(40),
            dec!(20),
            dec!(21),
            dec!(18),
            dec!(12.5),
            dec!(2.1),
            dec!(31)
        )
    );
    assert_eq!(
        annual,
        (
            dec!(42.5),
            dec!(20),
            dec!(21),
            dec!(17.5),
            dec!(50),
            dec!(8),
            dec!(33)
        )
    );
    assert_eq!(
        rewritten,
        (
            dec!(41),
            dec!(20),
            dec!(21),
            dec!(18),
            dec!(12.5),
            dec!(2.1),
            Decimal::ZERO
        ),
        "每股淨值照新值寫入；稅後淨利率、每股營收、每股稅前盈餘不被 0 覆蓋"
    );
}

#[tokio::test]
#[cfg_attr(
    not(feature = "integration-tests"),
    ignore = "需要外部服務（PostgreSQL），請加 --features integration-tests 執行"
)]
async fn monthly_revenue_and_alert_queries_through_repository() {
    dotenvy::dotenv().ok();
    if database::ping().await.is_err() {
        println!("跳過 monthly_revenue_and_alert_queries_through_repository：無資料庫連接");
        return;
    }
    cleanup().await;
    let repo = PgFinancialRepository::new();
    let revenue = DomainMonthlyRevenue {
        stock_symbol: SYMBOL.to_owned(),
        monthly: dec!(1100),
        last_month: dec!(900),
        last_year_this_month: dec!(1000),
        monthly_accumulated: dec!(3000),
        last_year_monthly_accumulated: dec!(2600),
        compared_with_last_month: dec!(22.22),
        compared_with_last_year_same_month: dec!(10),
        accumulated_compared_with_last_year: dec!(15.38),
        avg_price: dec!(100),
        lowest_price: dec!(97),
        highest_price: dec!(104),
        date: 202003,
        create_time: TaipeiDateTime::now(),
    };
    repo.save_monthly_revenue(&revenue)
        .await
        .expect("save_monthly_revenue");
    let (monthly, highest): (Decimal, Decimal) = sqlx::query_as(
        r#"SELECT "Monthly", highest_price FROM "Revenue" WHERE "SecurityCode" = $1 AND "Date" = 202003"#,
    )
    .bind(SYMBOL)
    .fetch_one(database::get_connection())
    .await
    .expect("讀回月營收");
    assert_eq!((monthly, highest), (dec!(1100), dec!(104)));

    // 以下只依賴「今天」或整張表，確認查詢本身可執行；歷史月份的假資料不在範圍內。
    let recent = repo
        .fetch_last_two_months_revenues()
        .await
        .expect("fetch_last_two_months_revenues");
    assert!(!recent.iter().any(|r| r.stock_symbol == SYMBOL));
    repo.rebuild_revenue_last_date()
        .await
        .expect("rebuild_revenue_last_date");
    assert!(
        repo.fetch_holding_revenue_alerts(190001)
            .await
            .expect("fetch_holding_revenue_alerts")
            .is_empty()
    );
    assert!(
        repo.fetch_holding_financial_alerts(1900, "Q1")
            .await
            .expect("fetch_holding_financial_alerts")
            .is_empty()
    );

    cleanup().await;
}
