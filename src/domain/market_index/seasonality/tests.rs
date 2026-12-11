use super::*;

fn value(year: i16, month: i8, percent: f64) -> MonthReturn {
    MonthReturn {
        year,
        month,
        percent,
    }
}

/// 平均、中位數（偶數取中間兩個的平均）、上漲比例與最好最差年份；沒有資料的月份不列。
#[test]
fn aggregates_by_month() {
    let stats = by_month(&[
        value(2021, 1, 4.0),
        value(2022, 1, -2.0),
        value(2023, 1, 1.0),
        value(2024, 1, 3.0),
        value(2023, 7, -1.5),
    ]);
    assert_eq!(stats.len(), 2);
    let january = &stats[0];
    assert_eq!((january.month, january.years), (1, 4));
    assert!((january.average - 1.5).abs() < 1e-12);
    assert!((january.median - 2.0).abs() < 1e-12);
    assert!((january.positive_rate - 75.0).abs() < 1e-12);
    assert_eq!(january.best.year, 2021);
    assert_eq!(january.worst.year, 2022);
    let july = &stats[1];
    assert_eq!(
        (july.month, july.median, july.positive_rate),
        (7, -1.5, 0.0)
    );
    assert!(by_month(&[]).is_empty());
}
