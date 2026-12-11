//! XIRR 的測試。

use jiff::civil::date;

use super::*;

fn close(actual: Option<f64>, expected: f64) -> bool {
    actual.is_some_and(|value| (value - expected).abs() < 1e-6)
}

/// 一年後收回 110 為 10%；期間中加碼與股利也能求解；兩年翻倍約 41.42%。
#[test]
fn xirr_matches_known_rates() {
    assert!(close(
        xirr(&[(date(2025, 1, 1), -100.0), (date(2026, 1, 1), 110.0)]),
        0.1
    ));
    assert!(close(
        xirr(&[(date(2024, 1, 1), -100.0), (date(2025, 12, 31), 200.0)]),
        2f64.sqrt() - 1.0
    ));
    // Excel XIRR 範例：-10000、2750、4250、3250、2750 → 37.336%。
    let excel = xirr(&[
        (date(2008, 1, 1), -10_000.0),
        (date(2008, 3, 1), 2_750.0),
        (date(2008, 10, 30), 4_250.0),
        (date(2009, 2, 15), 3_250.0),
        (date(2009, 4, 1), 2_750.0),
    ])
    .expect("有解");
    assert!((excel - 0.373_362_535).abs() < 1e-6, "{excel}");
    // 虧損：一年後只剩 80。
    assert!(close(
        xirr(&[(date(2025, 1, 1), -100.0), (date(2026, 1, 1), 80.0)]),
        -0.2
    ));
}

/// 只有投入或只有取回、空清單、報酬高到超出範圍時無解。
#[test]
fn xirr_none_without_solution() {
    assert_eq!(xirr(&[]), None);
    assert_eq!(xirr(&[(date(2025, 1, 1), -100.0)]), None);
    assert_eq!(
        xirr(&[(date(2025, 1, 1), 100.0), (date(2026, 1, 1), 100.0)]),
        None
    );
    assert_eq!(
        xirr(&[(date(2025, 1, 1), -1.0), (date(2025, 1, 2), 1e12)]),
        None
    );
}

/// 年化換回期間報酬。
#[test]
fn period_return_converts_annual_rate() {
    assert!((period_return(0.1, 365) - 0.1).abs() < 1e-12);
    assert!((period_return(0.21, 730) - 0.4641).abs() < 1e-9);
    assert_eq!(period_return(0.5, 0), 0.0);
}
