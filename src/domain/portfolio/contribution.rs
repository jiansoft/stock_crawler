//! 持股損益貢獻：一段期間內每檔股票賺賠多少、占組合損益的多少。
//!
//! 以「批」為單位：期末仍持有的批次與期間內賣出的批次。
//! - 期初價值：期間內買進的批次用買進成本，之前就持有的用期初收盤 × 股數。
//! - 期末價值：期間內賣出的批次用賣出金額（依股數分攤），其餘用期末收盤 × 股數。
//! - 股利：除息（除權）日落在期間內、已入帳的現金股利與股票股利（股票股利以面額計，和持股的
//!   累計股利同一口徑；配到的股數不會加進持股股數，所以這裡不會重複計算）。
//!
//! 貢獻 = 期末價值 − 期初價值 + 股利；同一檔的批次加總。

use std::collections::BTreeMap;

use anyhow::Result;
use async_trait::async_trait;
use jiff::civil::Date;

use super::view::HoldingView;

/// 一批持股在期間內的變化。
#[derive(Debug, Clone, PartialEq)]
pub struct LotChange {
    /// 股票代號。
    pub symbol: String,
    /// 股票名稱。
    pub name: String,
    /// 期初價值（元）；查不到期初價格時為 `None`，這批不計。
    pub start_value: Option<f64>,
    /// 期末價值（元）；查不到期末價格時為 `None`，這批不計。
    pub end_value: Option<f64>,
    /// 期間內入帳的股利（元）。
    pub dividends: f64,
    /// 這批是否在期間內賣出。
    pub sold: bool,
}

/// 一檔股票的期間貢獻。
#[derive(Debug, Clone, PartialEq)]
pub struct StockContribution {
    /// 股票代號。
    pub symbol: String,
    /// 股票名稱。
    pub name: String,
    /// 期初價值合計（元）。
    pub start_value: f64,
    /// 期末價值合計（元）。
    pub end_value: f64,
    /// 股利合計（元）。
    pub dividends: f64,
    /// 貢獻（元）＝期末 − 期初＋股利。
    pub contribution: f64,
    /// 期間報酬率（%）＝貢獻 ÷ 期初價值；期初價值不是正數時為 `None`。
    pub return_percent: Option<f64>,
    /// 期間內是否有批次賣出。
    pub sold: bool,
}

/// 整個組合的期間貢獻。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ContributionSummary {
    /// 依貢獻由大到小（同值依代號）。
    pub stocks: Vec<StockContribution>,
    /// 期初價值合計（元）。
    pub start_value: f64,
    /// 期末價值合計（元）。
    pub end_value: f64,
    /// 股利合計（元）。
    pub dividends: f64,
    /// 貢獻合計（元）。
    pub contribution: f64,
    /// 組合期間報酬率（%）；期初價值不是正數時為 `None`。
    pub return_percent: Option<f64>,
}

impl ContributionSummary {
    /// 貢獻最大的前 `n` 檔（只取正貢獻）。
    pub fn top(&self, n: usize) -> impl Iterator<Item = &StockContribution> {
        self.stocks
            .iter()
            .filter(|stock| stock.contribution > 0.0)
            .take(n)
    }

    /// 拖累最大的前 `n` 檔（只取負貢獻，最差的在前）。
    pub fn bottom(&self, n: usize) -> impl Iterator<Item = &StockContribution> {
        self.stocks
            .iter()
            .rev()
            .filter(|stock| stock.contribution < 0.0)
            .take(n)
    }
}

/// 查詢一個持股範圍在 `from`（不含）～`to`（含）期間的批次變化。
#[async_trait]
pub trait PortfolioContributionQuery: Send + Sync {
    /// 範圍內的批次：期末仍持有、或在期間內賣出的；期初價格取 `from` 當天以前最後一個交易日。
    async fn fetch_lot_changes(
        &self,
        view: &HoldingView,
        from: Date,
        to: Date,
    ) -> Result<Vec<LotChange>>;
}

/// 把批次加總成每檔貢獻；查不到期初或期末價格的批次略過。
pub fn summarize(lots: Vec<LotChange>) -> ContributionSummary {
    let mut by_symbol: BTreeMap<String, StockContribution> = BTreeMap::new();
    for lot in lots {
        let (Some(start), Some(end)) = (lot.start_value, lot.end_value) else {
            continue;
        };
        let stock = by_symbol
            .entry(lot.symbol.clone())
            .or_insert_with(|| StockContribution {
                symbol: lot.symbol,
                name: lot.name,
                start_value: 0.0,
                end_value: 0.0,
                dividends: 0.0,
                contribution: 0.0,
                return_percent: None,
                sold: false,
            });
        stock.start_value += start;
        stock.end_value += end;
        stock.dividends += lot.dividends;
        stock.sold |= lot.sold;
    }
    let mut summary = ContributionSummary::default();
    let mut stocks: Vec<StockContribution> = by_symbol.into_values().collect();
    for stock in &mut stocks {
        stock.contribution = stock.end_value - stock.start_value + stock.dividends;
        stock.return_percent = percent(stock.contribution, stock.start_value);
        summary.start_value += stock.start_value;
        summary.end_value += stock.end_value;
        summary.dividends += stock.dividends;
        summary.contribution += stock.contribution;
    }
    stocks.sort_by(|a, b| {
        b.contribution
            .total_cmp(&a.contribution)
            .then_with(|| a.symbol.cmp(&b.symbol))
    });
    summary.return_percent = percent(summary.contribution, summary.start_value);
    summary.stocks = stocks;
    summary
}

fn percent(gain: f64, base: f64) -> Option<f64> {
    (base > 0.0).then_some(gain / base * 100.0)
}

#[cfg(test)]
mod tests;
