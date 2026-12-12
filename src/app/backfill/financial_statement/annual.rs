use crate::core::util::datetime::TaipeiDateTime;
use crate::{
    app::backfill::acl::FinancialStatementAclMapper,
    app::backfill::financial_statement::update_roe_and_roa_for_zero_values,
    core::util::datetime::Weekend,
    domain::financial::entity::FinancialStatement as DomainFinancialStatement,
    domain::financial::repository::FinancialRepository, domain::registry::entity::StockSymbol,
    infra::crawler::wespai, infra::database::repository::financial::PgFinancialRepository,
};
use anyhow::Result;
use scopeguard::defer;

/// 一週只抓一次 wespai 年報的 Redis 旗標。
const ANNUAL_SKIP_KEY: &str = "financial_statement:annual";

/// <summary>
/// 更新台股年度財務報告。
/// 下載年度財報資料，過濾已存在與特別股資料後，寫入領域倉儲。
/// </summary>
pub async fn execute() -> Result<()> {
    if TaipeiDateTime::now().is_weekend() {
        return Ok(());
    }

    tracing::info!("更新台股年度財報開始");
    defer! {
       tracing::info!("更新台股年度財報結束");
    }

    run().await
}

/// 排程入口去掉週末判斷後的流程：一週一次的略過旗標 → 抓 wespai 年報 →
/// 只寫入資料庫還沒有的普通股 → 以 Yahoo 補該年度仍為 0 的欄位 →
/// 補 ROE／ROA 為 0 的列 → 設旗標。
async fn run() -> Result<()> {
    let cache_key = ANNUAL_SKIP_KEY;
    let is_jump = crate::infra::nosql::redis::CLIENT
        .get_bool(cache_key)
        .await?;
    if is_jump {
        return Ok(());
    }

    let profits = wespai::profit::visit().await?;
    if profits.is_empty() {
        tracing::warn!("profits from wespai is empty");
        return Ok(());
    }

    let financial_repo = PgFinancialRepository::new();
    let annual_year = profits[0].year;

    // 依據年份讀取現有的年度財報
    let annual = financial_repo.fetch_annual_statements(annual_year).await?;
    // 將現有的年度財報建立為以 "股票代碼-年度-季度" 為鍵值的 HashMap，供過濾使用
    let exist_fs: std::collections::HashMap<String, DomainFinancialStatement> = annual
        .into_iter()
        .map(|fs| {
            let key = format!("{}-{}-{}", fs.security_code, fs.year, fs.quarter);
            (key, fs)
        })
        .collect();

    // 將過濾後符合條件的財報資料轉換成領域實體 Vector
    let statements: Vec<DomainFinancialStatement> = profits
        .into_iter()
        // 過濾掉特別股/優先股 (特別股代碼中會包含英文字母)
        .filter(|profit| !StockSymbol(profit.security_code.clone()).is_preference())
        // 過濾掉已經存在於資料庫中的財報
        .filter(|profit| {
            let key = format!(
                "{}-{}-{}",
                profit.security_code, profit.year, profit.quarter
            );
            !exist_fs.contains_key(&key)
        })
        // 透過防腐層轉譯器將 DTO 轉成領域實體
        .map(FinancialStatementAclMapper::from_wespai)
        .collect();

    // 如果有需要新增或更新的財報，則呼叫領域倉儲的批次寫入
    if !statements.is_empty()
        && let Err(why) = financial_repo
            .batch_save_financial_statements(&statements)
            .await
    {
        tracing::error!(
            "Failed to financial_repo.batch_save_financial_statements because {:?}",
            why
        );
    }

    // 年度 EPS 流程會先建一列只有 EPS 的年報，上面「只寫入還沒有的」就跳過它，
    // 三率與每股淨值因此一直是 0；改以 Yahoo 年度損益表與 Q4 資產負債表補齊。
    let zero_filled = financial_repo
        .fill_zero_from_yahoo(annual_year, None)
        .await?;
    tracing::info!("年報補缺結束: year={annual_year} zero_filled={zero_filled}");

    update_roe_and_roa_for_zero_values(None).await?;

    crate::infra::nosql::redis::CLIENT
        .set(cache_key, true, 60 * 60 * 24 * 7)
        .await?;

    Ok(())
}

#[cfg(test)]
mod tests;
