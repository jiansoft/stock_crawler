//! 持股報酬的相關性、波動度與風險貢獻。
//!
//! 只用所有納入持股都有報酬的交易日（共同交易日）計算共變異數，矩陣才一致；
//! 期間內交易日不到八成的持股（新上市、長期停牌）不納入，另列在 `excluded`。

use std::collections::{BTreeMap, BTreeSet};

use jiff::civil::Date;

/// 共同交易日少於這個數時不計算。
pub const MIN_OBSERVATIONS: usize = 20;
/// 持股在期間內至少要有這個比例的交易日報酬才納入。
const MIN_COVERAGE: f64 = 0.8;
/// 年化用的每年交易日數。
const TRADING_DAYS_PER_YEAR: f64 = 252.0;

/// 一檔持股的市值與每日報酬（小數，例如 0.01 為 1%）。
#[derive(Debug, Clone)]
pub struct HoldingReturns {
    /// 股票代號。
    pub symbol: String,
    /// 股票名稱。
    pub name: String,
    /// 目前市值（元），用來算權重。
    pub market_value: f64,
    /// 各交易日的報酬。
    pub returns: BTreeMap<Date, f64>,
}

/// 一檔持股的風險指標。
#[derive(Debug, Clone, PartialEq)]
pub struct HoldingRisk {
    /// 股票代號。
    pub symbol: String,
    /// 股票名稱。
    pub name: String,
    /// 在納入持股中的市值權重（0～1）。
    pub weight: f64,
    /// 年化波動度（小數）。
    pub volatility: f64,
    /// 與其他納入持股的平均相關係數；只有一檔或波動為 0 時為 `None`。
    pub average_correlation: Option<f64>,
    /// 占組合變異數的比例（0～1 左右，可為負，全部加總為 1）。
    pub risk_contribution: f64,
}

/// 兩檔持股的相關係數。
#[derive(Debug, Clone, PartialEq)]
pub struct CorrelationPair {
    /// 第一檔代號。
    pub first: String,
    /// 第二檔代號。
    pub second: String,
    /// 相關係數（-1～1）。
    pub correlation: f64,
}

/// 組合的風險分析結果。
#[derive(Debug, Clone, PartialEq)]
pub struct PortfolioRisk {
    /// 第一個共同交易日。
    pub from: Date,
    /// 最後一個共同交易日。
    pub to: Date,
    /// 共同交易日數。
    pub observations: usize,
    /// 組合年化波動度（小數）。
    pub volatility: f64,
    /// 各持股年化波動度的權重平均；除以組合波動度即分散比率。
    pub weighted_volatility: f64,
    /// 所有兩兩組合相關係數的平均；不到兩檔時為 `None`。
    pub average_correlation: Option<f64>,
    /// 依權重由大到小。
    pub holdings: Vec<HoldingRisk>,
    /// 所有兩兩組合，相關係數由高到低。
    pub pairs: Vec<CorrelationPair>,
    /// 交易日不足而沒有納入的代號。
    pub excluded: Vec<String>,
}

/// 計算組合的相關係數、波動度與風險貢獻；沒有可納入的持股或共同交易日不足時回 `None`。
pub fn evaluate(holdings: Vec<HoldingReturns>) -> Option<PortfolioRisk> {
    let all_dates: BTreeSet<Date> = holdings
        .iter()
        .flat_map(|holding| holding.returns.keys().copied())
        .collect();
    let required = (all_dates.len() as f64 * MIN_COVERAGE).ceil() as usize;
    let (mut included, excluded): (Vec<HoldingReturns>, Vec<HoldingReturns>) =
        holdings.into_iter().partition(|holding| {
            holding.market_value > 0.0 && holding.returns.len() >= required.max(1)
        });
    included.sort_by(|a, b| {
        b.market_value
            .total_cmp(&a.market_value)
            .then_with(|| a.symbol.cmp(&b.symbol))
    });
    let mut excluded: Vec<String> = excluded.into_iter().map(|holding| holding.symbol).collect();
    excluded.sort();

    let common: Vec<Date> = all_dates
        .into_iter()
        .filter(|date| {
            included
                .iter()
                .all(|holding| holding.returns.contains_key(date))
        })
        .collect();
    let (&from, &to) = (common.first()?, common.last()?);
    if common.len() < MIN_OBSERVATIONS {
        return None;
    }
    let series: Vec<Vec<f64>> = included
        .iter()
        .map(|holding| common.iter().map(|date| holding.returns[date]).collect())
        .collect();
    let covariance = covariance_matrix(&series);
    let total_value: f64 = included.iter().map(|holding| holding.market_value).sum();
    let weights: Vec<f64> = included
        .iter()
        .map(|holding| holding.market_value / total_value)
        .collect();

    let size = included.len();
    let marginal: Vec<f64> = (0..size)
        .map(|i| (0..size).map(|j| covariance[i][j] * weights[j]).sum())
        .collect();
    let variance: f64 = (0..size).map(|i| weights[i] * marginal[i]).sum();
    let correlation = |i: usize, j: usize| {
        let scale = (covariance[i][i] * covariance[j][j]).sqrt();
        (scale > 0.0).then(|| (covariance[i][j] / scale).clamp(-1.0, 1.0))
    };

    let mut pairs = Vec::new();
    for i in 0..size {
        for j in (i + 1)..size {
            if let Some(value) = correlation(i, j) {
                pairs.push(CorrelationPair {
                    first: included[i].symbol.clone(),
                    second: included[j].symbol.clone(),
                    correlation: value,
                });
            }
        }
    }
    pairs.sort_by(|a, b| b.correlation.total_cmp(&a.correlation));

    let risks: Vec<HoldingRisk> = included
        .iter()
        .enumerate()
        .map(|(i, holding)| {
            let others: Vec<f64> = (0..size)
                .filter(|&j| j != i)
                .filter_map(|j| correlation(i, j))
                .collect();
            HoldingRisk {
                symbol: holding.symbol.clone(),
                name: holding.name.clone(),
                weight: weights[i],
                volatility: annualize(covariance[i][i]),
                average_correlation: mean(&others),
                risk_contribution: if variance > 0.0 {
                    weights[i] * marginal[i] / variance
                } else {
                    0.0
                },
            }
        })
        .collect();
    let weighted_volatility = risks.iter().map(|risk| risk.weight * risk.volatility).sum();
    let pair_values: Vec<f64> = pairs.iter().map(|pair| pair.correlation).collect();
    Some(PortfolioRisk {
        from,
        to,
        observations: common.len(),
        volatility: annualize(variance),
        weighted_volatility,
        average_correlation: mean(&pair_values),
        holdings: risks,
        pairs,
        excluded,
    })
}

/// 樣本共變異數矩陣（除以 n − 1）；每列長度相同且至少兩筆。
fn covariance_matrix(series: &[Vec<f64>]) -> Vec<Vec<f64>> {
    let observations = series.first().map_or(0, Vec::len);
    let means: Vec<f64> = series
        .iter()
        .map(|values| values.iter().sum::<f64>() / observations as f64)
        .collect();
    let denominator = (observations.saturating_sub(1)).max(1) as f64;
    (0..series.len())
        .map(|i| {
            (0..series.len())
                .map(|j| {
                    series[i]
                        .iter()
                        .zip(&series[j])
                        .map(|(a, b)| (a - means[i]) * (b - means[j]))
                        .sum::<f64>()
                        / denominator
                })
                .collect()
        })
        .collect()
}

/// 日變異數換成年化標準差。
fn annualize(daily_variance: f64) -> f64 {
    (daily_variance.max(0.0) * TRADING_DAYS_PER_YEAR).sqrt()
}

/// 平均；空的時候為 `None`。
fn mean(values: &[f64]) -> Option<f64> {
    (!values.is_empty()).then(|| values.iter().sum::<f64>() / values.len() as f64)
}

#[cfg(test)]
mod tests;
