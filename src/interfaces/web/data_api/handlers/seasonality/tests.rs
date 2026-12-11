use super::*;

fn row(year: i16, month: i16, percent: f64) -> MonthRow {
    MonthRow {
        year,
        month,
        percent,
    }
}

/// 個股上市當月（不是期間第一個月）不納入；加權指數照樣納入。
#[test]
fn listing_month_is_dropped_for_stocks() {
    let since = jiff::civil::date(2016, 12, 1);
    let today = jiff::civil::date(2026, 12, 12);
    let rows = || vec![row(2020, 3, 50.0), row(2020, 4, 2.0), row(2021, 3, -4.0)];
    let stock = response("X".into(), "名稱".into(), "total", 10, since, today, rows());
    assert_eq!(stock.from.as_deref(), Some("2020-04"));
    assert_eq!(stock.to.as_deref(), Some("2021-03"));
    assert_eq!(stock.current_month, 12);
    assert_eq!(stock.months.len(), 2);
    assert_eq!(stock.months[0].average_percent, -4.0);

    let index = response(
        "TAIEX".into(),
        "加權指數".into(),
        "price",
        10,
        since,
        today,
        rows(),
    );
    assert_eq!(index.from.as_deref(), Some("2020-03"));
    assert_eq!(index.months[0].years, 2);
    assert_eq!(index.months[0].best.year, 2020);

    let listed_at_start = vec![row(2016, 12, 1.0), row(2017, 1, 2.0)];
    let stock = response(
        "X".into(),
        String::new(),
        "total",
        10,
        since,
        today,
        listed_at_start,
    );
    assert_eq!(stock.from.as_deref(), Some("2016-12"));
}
