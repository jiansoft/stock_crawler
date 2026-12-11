//! 月份季節性：把逐月報酬依月份彙總成平均、中位數、上漲機率與最好、最差的年份。

/// 某年某月的報酬（%）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MonthReturn {
    /// 西元年。
    pub year: i16,
    /// 月份 1～12。
    pub month: i8,
    /// 當月報酬（%）。
    pub percent: f64,
}

/// 一個月份歷年的報酬統計。
#[derive(Debug, Clone, PartialEq)]
pub struct MonthStats {
    /// 月份 1～12。
    pub month: i8,
    /// 有資料的年數。
    pub years: usize,
    /// 平均報酬（%）。
    pub average: f64,
    /// 中位數報酬（%）。
    pub median: f64,
    /// 上漲年數占比（%）。
    pub positive_rate: f64,
    /// 報酬最好的那一年。
    pub best: MonthReturn,
    /// 報酬最差的那一年。
    pub worst: MonthReturn,
}

/// 依月份彙總；沒有資料的月份不列，回傳依月份排序。
pub fn by_month(returns: &[MonthReturn]) -> Vec<MonthStats> {
    (1..=12)
        .filter_map(|month| {
            let mut values: Vec<MonthReturn> = returns
                .iter()
                .copied()
                .filter(|value| value.month == month)
                .collect();
            if values.is_empty() {
                return None;
            }
            values.sort_by(|a, b| a.percent.total_cmp(&b.percent));
            let count = values.len();
            let middle = count / 2;
            let median = if count.is_multiple_of(2) {
                (values[middle - 1].percent + values[middle].percent) / 2.0
            } else {
                values[middle].percent
            };
            let positive = values.iter().filter(|value| value.percent > 0.0).count();
            Some(MonthStats {
                month,
                years: count,
                average: values.iter().map(|value| value.percent).sum::<f64>() / count as f64,
                median,
                positive_rate: positive as f64 * 100.0 / count as f64,
                best: values[count - 1],
                worst: values[0],
            })
        })
        .collect()
}

#[cfg(test)]
mod tests;
