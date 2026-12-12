//! 手動回補：三大財務報表與財務體質。
//!
//! - `test_backfill_financial_reports_for_symbols`：
//!   依 [`MANUAL_FINANCIAL_REPORT_SYMBOLS`] 從 Yahoo 採集指定股票的三大財務報表，
//!   不讀寫 Redis 略過旗標。
//! - `test_backfill_financial_reports_from_biggo_for_symbols`：
//!   依 [`MANUAL_FINANCIAL_REPORT_SYMBOLS`] 改從 BigGo 採集指定股票的三大財務報表
//!   （`source = 'biggo'`，Yahoo 長期失敗或沒有資料時補用）。
//! - `test_backfill_financial_reports_all`：
//!   一次採集全部上市櫃股票的三大財務報表（首次建檔用，約 3～4 小時）。
//! - `test_rebuild_financial_health`：
//!   立即以三大財務報表重算全市場財務體質，整批取代 `financial_health` 與每年度 F 分數歷史
//!   `financial_f_score_history`（等同 07:10 排程；首次建表或補抓財報後不想等排程時使用）。
//! - `test_repair_financial_statements_from_yahoo`：
//!   以 Yahoo 三大報表校正停在前一季的每股淨值、補齊季報與年報仍為 0 的欄位（指定年度區間）。

use crate::app::backfill::financial_report;

/// 手動採集三大財務報表的預設股票代號（逗號分隔）。
///
/// 可用環境變數 `MANUAL_FINANCIAL_REPORT_SYMBOLS` 覆蓋。
const MANUAL_FINANCIAL_REPORT_SYMBOLS: &str = "8042,2330,2881";

/// 採集指定股票的 Yahoo 三大財務報表（損益表、資產負債表、現金流量表）。
///
/// 每檔 5 次請求，不讀寫 Redis 略過旗標，適合補單檔或驗證資料。
/// 任一檔失敗即中止，方便看到錯誤原因。
///
/// `cargo test app::manual_backfill::financial::test_backfill_financial_reports_for_symbols -- --ignored --nocapture`
/// 可用 `MANUAL_FINANCIAL_REPORT_SYMBOLS=2330,2317` 指定股票。
#[tokio::test]
#[ignore]
async fn test_backfill_financial_reports_for_symbols() {
    dotenvy::dotenv().ok();

    let symbols = std::env::var("MANUAL_FINANCIAL_REPORT_SYMBOLS")
        .unwrap_or_else(|_| MANUAL_FINANCIAL_REPORT_SYMBOLS.to_string());
    let repo =
        crate::infra::database::repository::financial_report::PgFinancialReportRepository::new();

    for symbol in symbols.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let counts = financial_report::backfill_for_stock(&repo, symbol)
            .await
            .unwrap_or_else(|why| panic!("financial report backfill failed for {symbol}: {why:#}"));
        println!(
            "{symbol}: income={} balance={} cash_flow={}",
            counts.income_statements, counts.balance_sheets, counts.cash_flow_statements
        );
    }
}

/// 從 BigGo 採集指定股票的三大財務報表（Yahoo 的備援來源，`source = 'biggo'`）。
///
/// 每檔 9 次請求，不讀寫 Redis 略過旗標。任一檔失敗即中止，方便看到錯誤原因。
///
/// `cargo test app::manual_backfill::financial::test_backfill_financial_reports_from_biggo_for_symbols -- --ignored --nocapture`
/// 可用 `MANUAL_FINANCIAL_REPORT_SYMBOLS=2527,9938` 指定股票。
#[tokio::test]
#[ignore]
async fn test_backfill_financial_reports_from_biggo_for_symbols() {
    dotenvy::dotenv().ok();

    let symbols = std::env::var("MANUAL_FINANCIAL_REPORT_SYMBOLS")
        .unwrap_or_else(|_| MANUAL_FINANCIAL_REPORT_SYMBOLS.to_string());
    let repo =
        crate::infra::database::repository::financial_report::PgFinancialReportRepository::new();

    for symbol in symbols.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let counts = financial_report::backfill_from_biggo(&repo, symbol)
            .await
            .unwrap_or_else(|why| {
                panic!("BigGo financial report backfill failed for {symbol}: {why:#}")
            });
        println!(
            "{symbol}: income={} balance={} cash_flow={}",
            counts.income_statements, counts.balance_sheets, counts.cash_flow_statements
        );
    }
}

/// 一次採集全部上市櫃股票的 Yahoo 三大財務報表（首次建檔用）。
///
/// 約 1,800 檔、每檔 5 次請求，需要 3～4 小時。會寫入 7 天的 Redis 略過旗標，
/// 中斷後重跑會從未處理的股票接續；排程之後也會自然接手。
///
/// `cargo test app::manual_backfill::financial::test_backfill_financial_reports_all -- --ignored --nocapture`
#[tokio::test]
#[ignore]
async fn test_backfill_financial_reports_all() {
    dotenvy::dotenv().ok();

    let summary = financial_report::backfill_all()
        .await
        .expect("financial report backfill failed");

    println!("結束 test_backfill_financial_reports_all {summary:?}");
}

/// 立即重算全市場財務體質，整批取代 `financial_health` 與 `financial_f_score_history`。
///
/// 等同 07:10 排程 `calculation::financial_health::execute`，只讀三大財務報表、
/// 不呼叫外部來源。
///
/// 執行範例：
/// `cargo test app::manual_backfill::financial::test_rebuild_financial_health -- --ignored --nocapture`
#[tokio::test]
#[ignore]
async fn test_rebuild_financial_health() {
    dotenvy::dotenv().ok();

    crate::app::calculation::financial_health::execute()
        .await
        .expect("manual financial health rebuild failed");
}

/// 以 Yahoo 三大報表校正與補齊 `financial_statement` 的歷史季報與年報。
///
/// 從 `MANUAL_STATEMENT_REPAIR_TO` 年 Q4 往回到 `MANUAL_STATEMENT_REPAIR_FROM` 年 Q1，逐季：
/// 校正停在前一季的每股淨值與 EPS（`repair_lagging_per_share`），再補仍為 0 的三率、每股營收、
/// 每股稅前盈餘與每股淨值（`fill_zero_from_yahoo`）；最後逐年補年報。與 04:00 季報排程、
/// 年報排程用同一段 SQL，排程只處理近 8 季與最新年度，更早的缺值用這個入口一次補齊。
/// 只改原值為 0（或停在前一季）的欄位，重跑不會重複改。
///
/// 執行範例：
/// `cargo test app::manual_backfill::financial::test_repair_financial_statements_from_yahoo -- --ignored --nocapture`
/// 可用 `MANUAL_STATEMENT_REPAIR_FROM=2015`、`MANUAL_STATEMENT_REPAIR_TO=2026` 指定年度（預設 2015～今年）。
#[tokio::test]
#[ignore]
async fn test_repair_financial_statements_from_yahoo() {
    use crate::core::{declare::Quarter, util::datetime::ReportQuarter};
    use crate::domain::financial::repository::FinancialRepository;

    dotenvy::dotenv().ok();
    let year = |name: &str, default: i32| -> i32 {
        std::env::var(name).map_or(default, |raw| {
            raw.parse()
                .unwrap_or_else(|why| panic!("{name} 應為西元年: {raw} {why}"))
        })
    };
    let from = year("MANUAL_STATEMENT_REPAIR_FROM", 2015);
    let to = year(
        "MANUAL_STATEMENT_REPAIR_TO",
        i32::from(crate::core::util::datetime::today().year()),
    );
    let repo = crate::infra::database::repository::financial::PgFinancialRepository::new();

    // 由新到舊：連續幾季停在同一個值時，較新的一季要先比對到還沒校正的前一季。
    let (mut repaired, mut filled) = (0, 0);
    let mut report = ReportQuarter::new(to, Quarter::Q4);
    while report.year >= from {
        let lagging = repo
            .repair_lagging_per_share(report.year, report.quarter)
            .await
            .expect("repair_lagging_per_share");
        let zeros = repo
            .fill_zero_from_yahoo(report.year, Some(report.quarter))
            .await
            .expect("fill_zero_from_yahoo");
        println!(
            "{}{}: repaired={lagging} filled={zeros}",
            report.year, report.quarter
        );
        repaired += lagging;
        filled += zeros;
        report = report.previous();
    }
    for annual_year in (from..=to).rev() {
        let zeros = repo
            .fill_zero_from_yahoo(annual_year, None)
            .await
            .expect("fill_zero_from_yahoo annual");
        println!("{annual_year} 年報: filled={zeros}");
        filled += zeros;
    }
    println!(
        "結束 test_repair_financial_statements_from_yahoo repaired={repaired} filled={filled}"
    );
}
