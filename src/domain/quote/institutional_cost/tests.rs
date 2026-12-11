use super::*;

fn day(net_shares: i64, average_price: Option<f64>) -> FlowDay {
    FlowDay {
        net_shares,
        average_price,
    }
}

/// 買超、賣超分開依股數加權；沒有成交均價的日子只計股數，不影響均價。
#[test]
fn weighted_by_shares() {
    let days = [
        day(1_000, Some(100.0)),
        day(3_000, Some(110.0)),
        day(-2_000, Some(120.0)),
        day(0, Some(130.0)),
        day(500, None),
        day(9_000, Some(50.0)),
    ];
    let result = cost(&days, 5);
    assert_eq!(result.days, 5);
    assert_eq!(result.net_shares, 2_500);
    assert_eq!((result.buy_days, result.sell_days), (3, 1));
    assert_eq!((result.buy_shares, result.sell_shares), (4_500, 2_000));
    assert!((result.buy_price.expect("有買超") - 107.5).abs() < 1e-9);
    assert_eq!(result.sell_price, Some(120.0));
}

/// 資料少於區間時用全部資料；沒有買賣超時均價為 None。
#[test]
fn short_or_empty() {
    let result = cost(&[day(0, Some(10.0))], 20);
    assert_eq!(result.days, 1);
    assert_eq!((result.buy_price, result.sell_price), (None, None));
    assert_eq!(cost(&[], 20).days, 0);
}
