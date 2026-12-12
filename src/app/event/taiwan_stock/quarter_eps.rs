//! 台股季 EPS 更新事件。
//!
//! 此模組負責抓取「目前依法定申報期限，理論上應已完整公告」的正式季度 EPS，
//! 並在下一季季報所屬季度結束後，額外預抓已提早公告的下一季 EPS，
//! 再一併寫回 `financial_statement` 資料表。
//!
//! 這裡不再使用「目前時間減去固定天數」的猜測方式，而是改由
//! [`util::datetime::eps_report_quarter_targets_for_listed_and_otc`] 根據
//! 上市/上櫃公司的季報申報截止日與「季末隔天起即可預抓」規則推導目標季度清單，
//! 避免在截止日前過早切換主季度，同時也能提早收錄已公告的下一季資料。
//!
//! 公開資訊觀測站 Q2～Q4 的 EPS 是當年累計。單季值以「本季累計 − 資料庫已收錄的前幾季單季」還原
//! （Q4 與 Yahoo 同樣是全年減前三季）；前幾季在資料庫**沒有收齊**時改減來源站的上一季累計，
//! 以前直接減已收錄的部分，缺 Q1 的股票 Q2 會把累計值當單季寫入（例如 6825 2026Q2 0.78）。
//! 累計相減受加權股數變動影響，與損益表的單季 EPS 常差 0.01～0.1，所以只在缺前幾季時才用。
//! 只寫入還沒收錄的股票，已收錄的值不覆寫。

use crate::core::util::datetime::TaipeiDateTime;
use std::collections::{HashMap, HashSet};

use crate::{
    app::backfill::acl::FinancialStatementAclMapper,
    core::declare::{Quarter, StockExchangeMarket},
    core::util::{self, datetime::ReportQuarter},
    domain::financial::repository::FinancialRepository,
    infra::crawler::twse,
    infra::database::repository::financial::PgFinancialRepository,
};
use anyhow::Result;
use rust_decimal::Decimal;
use scopeguard::defer;

/// <summary>
/// 執行台股季 EPS 更新流程。
/// </summary>
pub async fn execute() -> Result<()> {
    tracing::info!("更新台股季度財報開始");
    defer! {
       tracing::info!("更新台股季度財報結束");
    }

    for target_report in
        util::datetime::eps_report_quarter_targets_for_listed_and_otc(TaipeiDateTime::now())
    {
        if let Err(why) = process_target_report(target_report).await {
            tracing::error!(
                "Failed to process quarterly EPS target {} {} because {:?}",
                target_report.year,
                target_report.quarter,
                why
            );
        }
    }

    Ok(())
}

/// 處理單一目標季度：找出還沒收錄的股票與前幾季已收錄的 EPS，再逐一市場抓取寫回。
async fn process_target_report(target_report: ReportQuarter) -> Result<()> {
    let financial_repo = PgFinancialRepository::new();
    let recorded: HashSet<String> = financial_repo
        .fetch_quarterly_statements(target_report.year, target_report.quarter)
        .await?
        .into_iter()
        .map(|fs| fs.security_code)
        .collect();
    let mut earlier = HashMap::new();
    for quarter in target_report.quarter.smaller_quarters() {
        let statements = financial_repo
            .fetch_quarterly_statements(target_report.year, quarter)
            .await?;
        for fs in statements {
            let entry: &mut EarlierQuarters = earlier.entry(fs.security_code).or_default();
            entry.sum += fs.earnings_per_share;
            entry.count += 1;
        }
    }

    for market in [
        StockExchangeMarket::Listed,
        StockExchangeMarket::OverTheCounter,
    ] {
        if let Err(why) = process_eps(
            market,
            target_report.year,
            target_report.quarter,
            &recorded,
            &earlier,
        )
        .await
        {
            tracing::error!(
                "Failed to update quarterly EPS for {} {} {} because {:?}",
                market,
                target_report.year,
                target_report.quarter,
                why
            );
            continue;
        }
    }

    Ok(())
}

/// 同一年度、目標季之前已收錄的單季 EPS。
#[derive(Debug, Default, Clone, Copy, PartialEq)]
struct EarlierQuarters {
    /// 單季 EPS 合計。
    sum: Decimal,
    /// 已收錄的季數。
    count: usize,
}

/// 依市場抓取指定季度的 EPS，還原成單季值後寫入還沒收錄（不在 `recorded`）的股票。
///
/// `earlier` 是資料庫已收錄的前幾季；收齊時以累計減掉它們，沒收齊時改減來源站的上一季累計，
/// 兩者都沒有（上一季 N/A、當季才上市櫃）就略過。
async fn process_eps(
    market: StockExchangeMarket,
    year: i32,
    quarter: Quarter,
    recorded: &HashSet<String>,
    earlier: &HashMap<String, EarlierQuarters>,
) -> Result<()> {
    let financial_repo = PgFinancialRepository::new();
    let cumulative = twse::eps::visit(market, year, quarter).await?;
    let previous_cumulative: HashMap<String, Decimal> = if quarter == Quarter::Q1 {
        HashMap::new()
    } else {
        twse::eps::visit(market, year, quarter.previous())
            .await?
            .into_iter()
            .map(|e| (e.stock_symbol, e.earnings_per_share))
            .collect()
    };

    for mut e in cumulative {
        if recorded.contains(&e.stock_symbol) {
            // 目標季度已收錄。
            continue;
        }
        let Some(single) = single_quarter_eps(
            quarter,
            e.earnings_per_share,
            earlier.get(&e.stock_symbol).copied().unwrap_or_default(),
            previous_cumulative.get(&e.stock_symbol).copied(),
        ) else {
            tracing::info!(
                "{} {year} {quarter} 前幾季沒收齊也沒有上一季累計 EPS，無法還原單季值，略過",
                e.stock_symbol
            );
            continue;
        };
        e.earnings_per_share = single;

        // 透過防腐層轉譯器，直接將 DTO 轉為領域實體
        let fs = FinancialStatementAclMapper::from_eps(e);

        if let Err(why) = financial_repo.save_earnings_per_share(&fs).await {
            tracing::error!("{:?}", why);
        }
    }

    Ok(())
}

/// 由公開資訊觀測站的 EPS 還原單季 EPS。
///
/// Q1 的來源值就是單季；Q2～Q4 的來源值是累計：前幾季在資料庫收齊時減掉它們的合計，
/// 否則減來源站的上一季累計，兩者都沒有時回傳 `None`。
fn single_quarter_eps(
    quarter: Quarter,
    cumulative: Decimal,
    earlier: EarlierQuarters,
    previous_cumulative: Option<Decimal>,
) -> Option<Decimal> {
    let needed = quarter.smaller_quarters().len();
    if needed == 0 {
        return Some(cumulative);
    }
    if earlier.count == needed {
        return Some(cumulative - earlier.sum);
    }
    previous_cumulative.map(|previous| cumulative - previous)
}

#[cfg(test)]
mod tests;
