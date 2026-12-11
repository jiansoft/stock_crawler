//! 每週持股摘要的「本週持股損益」：一週合計與貢獻最多、拖累最多的前三檔（N79）。
//!
//! 計算與 `/portfolio/contribution` 相同（[`crate::domain::portfolio::contribution`]）：
//! 期初取上週同一天以前最後一個交易日的收盤，期間內買進用成本、賣出用賣出金額，加上本週除息的股利。

use jiff::ToSpan;
use jiff::civil::Date;

use crate::app::event::taiwan_stock::add_thousand_separators;
use crate::domain::portfolio::contribution::{
    self, ContributionSummary, PortfolioContributionQuery, StockContribution,
};
use crate::domain::portfolio::view::HoldingView;

/// 前後各列幾檔。
const LISTED: usize = 3;

/// 本週（`date` 往前 7 天～`date`）的損益貢獻；查詢失敗或沒有可算的批次時回 `None`。
pub(super) async fn contribution_week(
    query: &impl PortfolioContributionQuery,
    view: &HoldingView,
    date: Date,
) -> Option<ContributionSummary> {
    let from = date.checked_sub(7.days()).ok()?;
    match query.fetch_lot_changes(view, from, date).await {
        Ok(lots) => {
            let summary = contribution::summarize(lots);
            (!summary.stocks.is_empty()).then_some(summary)
        }
        Err(why) => {
            tracing::warn!("每週持股摘要：讀取持股損益貢獻失敗: {why:#}");
            None
        }
    }
}

/// 合計一行，貢獻前三、拖累前三各一行（沒有正／負貢獻的那行不列）。
pub(super) fn lines(summary: Option<&ContributionSummary>) -> Vec<String> {
    let Some(summary) = summary else {
        return Vec::new();
    };
    let total = match summary.return_percent {
        Some(percent) => format!("{}（{percent:+.2}%）", money(summary.contribution)),
        None => money(summary.contribution),
    };
    let mut lines = vec![format!("💰 本週持股損益 {total}")];
    let top = join(summary.top(LISTED));
    if !top.is_empty() {
        lines.push(format!("• 貢獻最多：{top}"));
    }
    let bottom = join(summary.bottom(LISTED));
    if !bottom.is_empty() {
        lines.push(format!("• 拖累最多：{bottom}"));
    }
    lines
}

fn join<'a>(stocks: impl Iterator<Item = &'a StockContribution>) -> String {
    let parts: Vec<String> = stocks
        .map(|stock| {
            format!(
                "{} {} {}",
                stock.symbol,
                stock.name,
                money(stock.contribution)
            )
        })
        .collect();
    parts.join("、")
}

/// 帶正負號、千分位的整數元。
fn money(value: f64) -> String {
    let rounded = value.round();
    let sign = if rounded > 0.0 {
        "+"
    } else if rounded < 0.0 {
        "-"
    } else {
        ""
    };
    format!(
        "{sign}{} 元",
        add_thousand_separators(&format!("{:.0}", rounded.abs()))
    )
}
