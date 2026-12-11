//! 持股損益貢獻的測試。

use super::*;

fn lot(
    symbol: &str,
    start: Option<f64>,
    end: Option<f64>,
    dividends: f64,
    sold: bool,
) -> LotChange {
    LotChange {
        symbol: symbol.to_owned(),
        name: format!("{symbol}名"),
        start_value: start,
        end_value: end,
        dividends,
        sold,
    }
}

/// 同一檔的批次加總；依貢獻排序；缺價格的批次不計；組合報酬以期初價值合計為分母。
#[test]
fn summarize_adds_lots_and_sorts() {
    let summary = summarize(vec![
        lot("2330", Some(1_000.0), Some(1_200.0), 0.0, false),
        lot("2330", Some(500.0), Some(450.0), 30.0, true),
        lot("1101", Some(800.0), Some(600.0), 10.0, false),
        lot("0050", Some(400.0), Some(400.0), 0.0, false),
        lot("9999", None, Some(100.0), 0.0, false),
        lot("8888", Some(100.0), None, 0.0, false),
    ]);
    let symbols: Vec<&str> = summary.stocks.iter().map(|s| s.symbol.as_str()).collect();
    assert_eq!(symbols, ["2330", "0050", "1101"]);
    let tsmc = &summary.stocks[0];
    assert_eq!(tsmc.start_value, 1_500.0);
    assert_eq!(tsmc.end_value, 1_650.0);
    assert_eq!(tsmc.dividends, 30.0);
    assert_eq!(tsmc.contribution, 180.0);
    assert_eq!(tsmc.return_percent, Some(12.0));
    assert!(tsmc.sold, "有一批在期間內賣出");
    assert!(!summary.stocks[1].sold);
    assert_eq!(summary.stocks[2].contribution, -190.0);
    assert_eq!(summary.start_value, 2_700.0);
    assert_eq!(summary.end_value, 2_650.0);
    assert_eq!(summary.dividends, 40.0);
    assert_eq!(summary.contribution, -10.0);
    let total = summary.return_percent.expect("期初價值為正");
    assert!((total - (-10.0 / 2_700.0 * 100.0)).abs() < 1e-9);

    let top: Vec<&str> = summary.top(3).map(|s| s.symbol.as_str()).collect();
    assert_eq!(top, ["2330"], "前三只取正貢獻");
    let bottom: Vec<&str> = summary.bottom(3).map(|s| s.symbol.as_str()).collect();
    assert_eq!(bottom, ["1101"], "後三只取負貢獻");
}

/// 沒有批次或期初價值為 0 時報酬率為 `None`。
#[test]
fn empty_or_zero_base_has_no_return() {
    let empty = summarize(Vec::new());
    assert!(empty.stocks.is_empty());
    assert_eq!(empty.return_percent, None);
    let zero = summarize(vec![lot("2330", Some(0.0), Some(10.0), 0.0, false)]);
    assert_eq!(zero.stocks[0].return_percent, None);
    assert_eq!(zero.return_percent, None);
}
