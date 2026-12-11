//! 資金加權報酬率（XIRR）：讓所有現金流折現後總和為 0 的年化報酬率。
//!
//! 現金流以投資人角度記：投入（買進、期初市值）為負，取回（賣出、股利、期末市值）為正；
//! 折現期間以日曆日 ÷ 365 計。

use jiff::civil::Date;

/// 求解範圍下限（−99.99%）。
const LOWER: f64 = -0.9999;
/// 求解範圍上限（年化 100 萬倍；超過就視為無解）。
const UPPER: f64 = 1e6;
/// 二分法迭代次數上限。
const ITERATIONS: usize = 300;

/// 年化資金加權報酬率（小數，0.1 為 10%）。
///
/// 現金流至少要有一筆負、一筆正，且在求解範圍內有變號時才有解，否則回 `None`。
pub fn xirr(flows: &[(Date, f64)]) -> Option<f64> {
    let first = flows.iter().map(|(date, _)| *date).min()?;
    let has_negative = flows.iter().any(|(_, amount)| *amount < 0.0);
    let has_positive = flows.iter().any(|(_, amount)| *amount > 0.0);
    if !has_negative || !has_positive {
        return None;
    }
    let years: Vec<(f64, f64)> = flows
        .iter()
        .map(|(date, amount)| (f64::from((*date - first).get_days()) / 365.0, *amount))
        .collect();
    let npv = |rate: f64| -> f64 {
        years
            .iter()
            .map(|(t, amount)| amount / (1.0 + rate).powf(*t))
            .sum()
    };
    let (mut low, mut high) = (LOWER, 1.0);
    let mut npv_low = npv(low);
    let mut npv_high = npv(high);
    while npv_low.signum() == npv_high.signum() {
        if high >= UPPER {
            return None;
        }
        high *= 10.0;
        npv_high = npv(high);
    }
    for _ in 0..ITERATIONS {
        let mid = (low + high) / 2.0;
        let npv_mid = npv(mid);
        if npv_mid == 0.0 || (high - low) < 1e-12 {
            return Some(mid);
        }
        if npv_mid.signum() == npv_low.signum() {
            low = mid;
            npv_low = npv_mid;
        } else {
            high = mid;
        }
    }
    Some((low + high) / 2.0)
}

/// 把年化報酬率換成 `days` 天期間的報酬率（小數）。
pub fn period_return(annual: f64, days: i32) -> f64 {
    (1.0 + annual).powf(f64::from(days) / 365.0) - 1.0
}

#[cfg(test)]
mod tests;
