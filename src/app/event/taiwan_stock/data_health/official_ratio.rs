//! 官方股價淨值比核對：最近交易日的日線淨值比與證交所、櫃買中心公布值差太多的股票。
//!
//! 日線的淨值比是收盤 ÷ 我們存的每股淨值，季報寫錯（2026Q3 有 26 檔誤植成上一季的數字）時會跟著錯，
//! 但欄位不是 0、也不會報錯，只有和官方值比才看得出來。配股除權後新股本還沒反映在每股淨值的股票，日線
//! 已除以稀釋倍數、官方還沒，差異是正常的，不列。

use std::collections::HashMap;
use std::future::Future;

use rust_decimal::Decimal;

use super::*;
use crate::{
    app::backfill::official_ratio::Market,
    domain::quote::official_ratio::OfficialRatio,
    infra::database::repository::{book_value_dilution, official_ratio as official_ratio_repo},
};

/// 與官方值相差超過這個百分比才列（2026-12-11 實測 1,982 檔中 17 檔，多數是季報誤植）。
const DEVIATION_LIMIT_PERCENT: i64 = 10;

/// 最多列出幾檔，其餘只計數。
const LISTED: usize = 10;

/// 核對 `date` 的股價淨值比；沒有交易日、查詢或抓取失敗也列為問題。`fetch` 抓一個市場某天的官方值，測試可替換。
pub(super) async fn official_ratio_check<F, Fut>(date: Option<Date>, fetch: F) -> Check
where
    F: Fn(Market, Date) -> Fut,
    Fut: Future<Output = Result<Vec<OfficialRatio>>>,
{
    let problems = match date {
        Some(date) => match deviations_on(date, fetch).await {
            Ok(problems) => problems,
            Err(why) => {
                tracing::warn!("核對 {date} 官方股價淨值比失敗: {why:#}");
                vec!["核對失敗，見 warn 日誌".to_owned()]
            }
        },
        None => vec!["近期沒有交易日可核對".to_owned()],
    };
    Check::new("官方淨值比核對", problems)
}

/// 抓兩個市場 `date` 的官方值與日線比對。
async fn deviations_on<F, Fut>(date: Date, fetch: F) -> Result<Vec<String>>
where
    F: Fn(Market, Date) -> Fut,
    Fut: Future<Output = Result<Vec<OfficialRatio>>>,
{
    let mut official = fetch(Market::Listed, date).await?;
    official.extend(fetch(Market::Otc, date).await?);
    let ours = official_ratio_repo::fetch_price_to_book(date).await?;
    let diluted = book_value_dilution::fetch_dilutions(date).await?;
    Ok(deviation_problems(date, &official, &ours, &diluted))
}

/// 差異超過 [`DEVIATION_LIMIT_PERCENT`]% 的股票，依差異由大到小列出前 [`LISTED`] 檔；官方沒有資料也是問題。
fn deviation_problems(
    date: Date,
    official: &[OfficialRatio],
    ours: &HashMap<String, Decimal>,
    diluted: &HashMap<String, Decimal>,
) -> Vec<String> {
    if official.is_empty() {
        return vec![format!("{date} 抓不到官方淨值比")];
    }
    let limit = Decimal::from(DEVIATION_LIMIT_PERCENT) / Decimal::ONE_HUNDRED;
    let mut deviations: Vec<(Decimal, String)> = official
        .iter()
        .filter(|row| !diluted.contains_key(&row.stock_symbol))
        .filter_map(|row| {
            let theirs = row.price_to_book_ratio.filter(|ratio| !ratio.is_zero())?;
            let mine = *ours.get(&row.stock_symbol)?;
            // 官方只有兩位小數，低淨值比時捨入就差好幾個百分點，另要求差 0.05 以上。
            let gap = (mine - theirs).abs();
            let deviation = gap / theirs;
            (deviation > limit && gap > Decimal::new(5, 2)).then(|| {
                let line = format!("{} {}（官方 {theirs}）", row.stock_symbol, mine.round_dp(2));
                (deviation, line)
            })
        })
        .collect();
    if deviations.is_empty() {
        return Vec::new();
    }
    deviations.sort_by(|a, b| b.cmp(a));
    let listed: Vec<&str> = deviations
        .iter()
        .take(LISTED)
        .map(|(_, line)| line.as_str())
        .collect();
    let more = if deviations.len() > LISTED { "…" } else { "" };
    vec![format!(
        "{date} 有 {} 檔與官方差 {DEVIATION_LIMIT_PERCENT}% 以上（請核對最近一季每股淨值）：{}{more}",
        deviations.len(),
        listed.join("、")
    )]
}

#[cfg(test)]
mod tests;
