//! 持股損益貢獻 handler 的單元測試（期間解析）。

use jiff::civil::date;

use super::*;

/// 迄日省略為今天、起日省略為往前 30 天；起日不早於迄日、超過 3660 天或格式錯誤都拒絕。
#[test]
fn period_defaults_and_validation() {
    let today = date(2026, 12, 12);
    assert_eq!(period(None, None, today), Ok((date(2026, 11, 12), today)));
    assert_eq!(
        period(Some("2026-01-01"), Some("2026-06-30"), today),
        Ok((date(2026, 1, 1), date(2026, 6, 30)))
    );
    assert_eq!(
        period(Some("2026-12-12"), None, today),
        Err("from 必須早於 to")
    );
    assert_eq!(
        period(Some("2016-01-01"), Some("2026-12-12"), today),
        Err("期間不可超過 3660 天")
    );
    assert!(period(Some("2026-1-1"), None, today).is_err());
    assert!(period(None, Some("bad"), today).is_err());
    assert_eq!(
        period(None, None, Date::MIN),
        Err("to 超出可計算的日期範圍")
    );
}
