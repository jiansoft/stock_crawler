//! 加權報酬指數（`index` 表 `TAIEX_TR`）的每日更新與歷史回補。
//!
//! 報酬指數把成分股現金股利再投入，用來比較「含息」績效；來源是 TWSE `MFI94U`
//! （[`twse::total_return_index`](crate::infra::crawler::twse::total_return_index)，一次一個月，2003-01-02 起）。漲跌點數以前一個交易日的報酬指數
//! 計算（區間第一天往資料庫找前一筆，找不到就是 0）；成交股數、金額、筆數對報酬指數沒有意義，存 0。

use std::time::Duration;

use anyhow::{Context, Result};
use jiff::ToSpan;
use jiff::civil::Date;
use rust_decimal::Decimal;

use crate::domain::market_index::entity::MarketIndex;
use crate::domain::market_index::regime::IndexCloseQuery;
use crate::domain::market_index::repository::MarketIndexRepository;
use crate::infra::crawler::twse;
use crate::infra::database::repository::market_index::PgMarketIndexRepository;

/// 報酬指數在 `index` 表的類別。
pub const CATEGORY: &str = "TAIEX_TR";

/// 每日更新：抓上個月與本月寫到 `today`，回傳寫入（含已存在）的列數。
///
/// 連上個月一起抓，月初也能補上上月底當時還沒公布的交易日；已存在的列只更新 `update_time`。
///
/// # Errors
///
/// 抓取或寫入失敗時回傳錯誤。
pub async fn execute(today: Date) -> Result<usize> {
    let from = today
        .first_of_month()
        .yesterday()
        .context("計算上個月")?
        .first_of_month();
    backfill(from, today, Duration::ZERO).await
}

/// 回補 `from`～`to`（含）的報酬指數，回傳寫入（含已存在）的列數；月與月之間暫停 `pause`。
///
/// # Errors
///
/// 任一月份抓取或寫入失敗就回傳錯誤（訊息含月份）；之前的月份已寫入，可從該月重跑。
pub async fn backfill(from: Date, to: Date, pause: Duration) -> Result<usize> {
    let repo = PgMarketIndexRepository::new();
    let first_month = from.first_of_month();
    let mut previous = previous_close(&repo, first_month).await?;
    let mut month = first_month;
    let mut written = 0;
    while month <= to {
        if month > first_month && !pause.is_zero() {
            tokio::time::sleep(pause).await;
        }
        let dto = twse::total_return_index::visit(month)
            .await
            .with_context(|| format!("抓取 {} 報酬指數", month.strftime("%Y-%m")))?;
        for (date, value) in dto.points() {
            if (from..=to).contains(&date) {
                repo.save(&entity(date, value, previous))
                    .await
                    .with_context(|| format!("寫入 {date} 報酬指數"))?;
                written += 1;
            }
            previous = Some(value);
        }
        month = month.checked_add(1.month()).context("計算下個月")?;
    }
    Ok(written)
}

/// `before` 之前最近一個交易日的報酬指數。
async fn previous_close(repo: &PgMarketIndexRepository, before: Date) -> Result<Option<Decimal>> {
    let until = before.yesterday().context("計算前一天")?;
    let closes = repo
        .fetch_index_closes(CATEGORY, Some(until), 1)
        .await
        .context("讀取前一筆報酬指數")?;
    Ok(closes
        .first()
        .and_then(|(_, close)| Decimal::try_from(*close).ok())
        .map(|close| close.round_dp(2)))
}

/// 一天的報酬指數列；`previous` 為前一個交易日的值（沒有時漲跌為 0）。
fn entity(date: Date, value: Decimal, previous: Option<Decimal>) -> MarketIndex {
    let change = previous.map_or(Decimal::ZERO, |previous| value - previous);
    MarketIndex::new(
        CATEGORY.to_owned(),
        date,
        value,
        change,
        Decimal::ZERO,
        Decimal::ZERO,
        Decimal::ZERO,
    )
}

#[cfg(test)]
mod tests;
