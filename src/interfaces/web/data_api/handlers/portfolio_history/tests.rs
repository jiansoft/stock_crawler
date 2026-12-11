//! `/portfolio/history` handler：持股的時間加權報酬、月報酬、最大回撤與大盤比較的測試。

use crate::core::util::datetime::ymd;
use jiff::civil::Date;
use rust_decimal_macros::dec;

use super::*;

fn day(day: u32) -> Date {
    ymd(2026, 4, day).expect("有效日期")
}

/// 週末的買賣併入下一個交易日；同一交易日的多筆相加；超過最後一天的不計。
#[test]
fn attach_flows_moves_weekend_flows_to_next_trading_day() {
    let values = [day(24), day(27), day(28)]
        .into_iter()
        .map(|date| ValueRow {
            date,
            market_value: dec!(100),
        })
        .collect();
    let flows = vec![
        FlowRow {
            date: day(25),
            buys: dec!(10),
            sells: dec!(0),
        },
        FlowRow {
            date: day(27),
            buys: dec!(5),
            sells: dec!(3),
        },
        FlowRow {
            date: day(30),
            buys: dec!(99),
            sells: dec!(0),
        },
    ];
    let points = attach_flows(values, flows);
    assert_eq!(
        points
            .iter()
            .map(|point| (point.buys, point.sells))
            .collect::<Vec<_>>(),
        vec![(dec!(0), dec!(0)), (dec!(15), dec!(3)), (dec!(0), dec!(0))]
    );
}

fn point(date: Date, market_value: Decimal, buys: Decimal, sells: Decimal) -> ValuePoint {
    ValuePoint {
        date,
        market_value,
        buys,
        sells,
    }
}

/// 滿一年才有年化；期間報酬與年化一致；只有一天或沒有市值時無解。
#[test]
fn money_weighted_reports_period_and_annual() {
    let start = ymd(2025, 4, 24).expect("有效日期");
    let points = [
        point(start, dec!(100), dec!(0), dec!(0)),
        point(day(24), dec!(110), dec!(0), dec!(0)),
    ];
    assert_eq!(money_weighted(&points, &[]), Some((10.0, Some(10.0))));
    // 中途加碼 100、取回股利 10：投入 200、取回 10＋期末 210。
    let mid = ymd(2025, 10, 24).expect("有效日期");
    let points = [
        point(start, dec!(100), dec!(0), dec!(0)),
        point(mid, dec!(200), dec!(100), dec!(0)),
        point(day(24), dec!(210), dec!(0), dec!(0)),
    ];
    let (period, annual) = money_weighted(&points, &[(mid, 10.0)]).expect("有解");
    assert!(period > 10.0 && annual.is_some(), "{period} {annual:?}");
    assert_eq!(
        money_weighted(&[point(start, dec!(100), dec!(0), dec!(0))], &[]),
        None
    );
    assert_eq!(money_weighted(&[], &[]), None);
}
