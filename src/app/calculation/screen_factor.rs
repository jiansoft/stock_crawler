//! 收盤後寫入每日選股因子（`daily_screen_factor`：回測用的近 20 日平均成交金額與融資餘額變化）。

use anyhow::{Context, Result};
use jiff::{ToSpan, civil::Date};

use crate::infra::database::repository::screen_factor::PgScreenFactorRepository;

/// 收盤時連同前幾個日曆天一起重算，補上晚到或重抓的融資資料。
const RECALCULATE_DAYS: i32 = 10;

/// 重算並寫入 `date` 與之前 [`RECALCULATE_DAYS`] 天的選股因子，回傳寫入列數。
///
/// # Errors
///
/// 查詢或寫入失敗時回傳錯誤。
pub async fn calculate_screen_factors(date: Date) -> Result<u64> {
    calculate_screen_factors_between(date - RECALCULATE_DAYS.days(), date).await
}

/// 重算 `from`～`to`（含）每個交易日的選股因子（手動回補用），回傳寫入列數。
///
/// # Errors
///
/// 查詢或寫入失敗時回傳錯誤。
pub async fn calculate_screen_factors_between(from: Date, to: Date) -> Result<u64> {
    PgScreenFactorRepository::new()
        .replace_range(from, to)
        .await
        .with_context(|| format!("寫入 {from}～{to} 的選股因子失敗"))
}

#[cfg(test)]
mod tests;
