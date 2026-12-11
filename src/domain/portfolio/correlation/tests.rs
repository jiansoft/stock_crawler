use super::*;

/// 從 2026-01-01 起連續編日期的報酬序列。
fn holding(symbol: &str, market_value: f64, returns: &[f64]) -> HoldingReturns {
    let start = jiff::civil::date(2026, 1, 1);
    HoldingReturns {
        symbol: symbol.to_owned(),
        name: format!("{symbol} 名稱"),
        market_value,
        returns: returns
            .iter()
            .enumerate()
            .map(|(day, value)| (start + jiff::Span::new().days(day as i64), *value))
            .collect(),
    }
}

/// 有正有負、長度 40 的報酬序列。
fn wave(scale: f64) -> Vec<f64> {
    (0..40)
        .map(|day| scale * if day % 3 == 0 { -0.01 } else { 0.012 } * f64::from(day % 5 + 1))
        .collect()
}

/// 完全同向的兩檔相關係數為 1、反向為 -1；風險貢獻加總為 1。
#[test]
fn correlation_and_risk_contribution() {
    let base = wave(1.0);
    let opposite: Vec<f64> = base.iter().map(|value| -value).collect();
    let risk = evaluate(vec![
        holding("A", 300.0, &base),
        holding("B", 100.0, &wave(2.0)),
        holding("C", 100.0, &opposite),
    ])
    .expect("可計算");
    assert_eq!(risk.observations, 40);
    assert_eq!(risk.holdings[0].symbol, "A");
    assert!((risk.holdings[0].weight - 0.6).abs() < 1e-12);
    let pair = |a: &str, b: &str| {
        risk.pairs
            .iter()
            .find(|pair| pair.first == a && pair.second == b)
            .map(|pair| pair.correlation)
            .expect("有這一對")
    };
    assert!((pair("A", "B") - 1.0).abs() < 1e-9);
    assert!((pair("A", "C") + 1.0).abs() < 1e-9);
    assert_eq!(risk.pairs[0].correlation, pair("A", "B"));
    let contribution: f64 = risk.holdings.iter().map(|h| h.risk_contribution).sum();
    assert!((contribution - 1.0).abs() < 1e-9, "{contribution}");
    // 反向持股降低組合波動：組合波動低於權重平均波動。
    assert!(risk.volatility < risk.weighted_volatility);
    assert!(risk.holdings[2].risk_contribution < 0.0);
}

/// 交易日不到八成的持股不納入；只看其餘持股都有的日子。
#[test]
fn sparse_holding_is_excluded() {
    let risk = evaluate(vec![
        holding("A", 100.0, &wave(1.0)),
        holding("NEW", 100.0, &wave(1.0)[..10]),
        holding("ZERO", 0.0, &wave(1.0)),
    ])
    .expect("可計算");
    assert_eq!(risk.excluded, ["NEW", "ZERO"]);
    assert_eq!(risk.holdings.len(), 1);
    assert_eq!(risk.average_correlation, None);
    assert_eq!(risk.holdings[0].average_correlation, None);
    assert!((risk.holdings[0].risk_contribution - 1.0).abs() < 1e-12);
    assert!((risk.volatility - risk.weighted_volatility).abs() < 1e-12);
}

/// 共同交易日不足或沒有持股時不計算。
#[test]
fn too_few_observations() {
    assert!(evaluate(Vec::new()).is_none());
    assert!(evaluate(vec![holding("A", 100.0, &wave(1.0)[..10])]).is_none());
}

/// 波動為 0 的持股沒有相關係數，也不讓組合計算失敗。
#[test]
fn flat_series_has_no_correlation() {
    let risk = evaluate(vec![
        holding("A", 100.0, &wave(1.0)),
        holding("FLAT", 100.0, &[0.0; 40]),
    ])
    .expect("可計算");
    assert!(risk.pairs.is_empty());
    assert_eq!(risk.holdings[1].volatility, 0.0);
    assert_eq!(risk.holdings[1].risk_contribution, 0.0);
}
