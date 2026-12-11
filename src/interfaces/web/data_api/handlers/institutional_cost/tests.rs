use super::*;

fn row(day: i8, foreign: i64, trust: Option<i64>, price: Option<f64>) -> FlowRow {
    FlowRow {
        date: jiff::civil::date(2026, 12, day),
        foreign_net: Some(foreign),
        trust_net: trust,
        dealer_net: Some(0),
        average_price: price,
    }
}

/// 四類法人各四個區間；合計把缺值當 0；收盤相對買超均價。
#[test]
fn builds_items_for_each_investor_and_window() {
    let rows = [
        row(11, 2_000, Some(-1_000), Some(110.0)),
        row(10, 2_000, None, Some(90.0)),
    ];
    let result = response("2330".into(), Some(120.0), &rows);
    assert_eq!(result.date.as_deref(), Some("2026-12-11"));
    assert_eq!(result.items.len(), 16);
    let foreign = &result.items[0];
    assert_eq!(
        (foreign.investor.as_str(), foreign.window, foreign.days),
        ("foreign", 20, 2)
    );
    assert_eq!((foreign.net_lots, foreign.buy_lots), (4, 4));
    assert_eq!(foreign.buy_price, Some(100.0));
    assert_eq!(foreign.close_vs_buy_percent, Some(20.0));
    let trust = &result.items[4];
    assert_eq!(
        (trust.investor.as_str(), trust.sell_lots, trust.sell_price),
        ("trust", 1, Some(110.0))
    );
    assert_eq!(trust.close_vs_buy_percent, None);
    let total = &result.items[12];
    assert_eq!((total.investor.as_str(), total.net_lots), ("total", 3));

    let empty = response("2330".into(), None, &[]);
    assert!(empty.items.is_empty() && empty.date.is_none());
}
