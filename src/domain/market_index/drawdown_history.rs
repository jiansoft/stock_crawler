//! 大盤回檔的歷史參考：過去自 52 週（[`WEEKS_52_DAYS`](crate::domain::market_index::regime::WEEKS_52_DAYS) 個交易日）最高收盤回檔第一次達某一級之後，
//! 指數接下來的報酬，以及同期間任意一天進場的報酬當基準。
//!
//! 一段回檔第一次跌破門檻算一次；回到距高點 [`REARM_PERCENT`](crate::domain::market_index::drawdown_history::REARM_PERCENT)% 以內才重新計算，避免同一段回檔
//! 反覆跌破門檻時重複計數。報酬用指數收盤，不含息。

use jiff::civil::Date;

use super::regime::WEEKS_52_DAYS;

/// 回到距 52 週高點幾 % 以內才重新計算下一次回檔。
pub const REARM_PERCENT: f64 = 5.0;

/// 統計的持有天數（交易日）。
pub const HORIZONS: [usize; 2] = [20, 250];

/// 至少要有幾次已完成的回檔才提供參考。
pub const MIN_EPISODES: usize = 3;

/// 再跌幅度的觀察期（交易日）。
const FURTHER_DAYS: usize = 250;

/// 某個持有天數的報酬統計。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ForwardStat {
    /// 持有天數（交易日）。
    pub days: usize,
    /// 有完整資料的樣本數。
    pub samples: usize,
    /// 平均報酬（%）。
    pub average: f64,
    /// 報酬為正的比例（%）。
    pub positive_rate: f64,
}

/// 某一級回檔的歷史統計。
#[derive(Debug, Clone, PartialEq)]
pub struct DrawdownHistory {
    /// 回檔門檻（%）。
    pub level: u32,
    /// 資料起日。
    pub since: Date,
    /// 過去達到這一級的次數（不含最新一天剛發生的這次）。
    pub episodes: usize,
    /// 回檔達門檻當天收盤進場、持有 [`HORIZONS`] 天的報酬。
    pub forward: Vec<ForwardStat>,
    /// 任意一天收盤進場、持有 [`HORIZONS`] 天的報酬。
    pub baseline: Vec<ForwardStat>,
    /// 達門檻之後 250 個交易日內的最低收盤相對當天的平均跌幅（%，負值）；沒有完整觀察期時為 `None`。
    pub further_average: Option<f64>,
}

impl DrawdownHistory {
    /// 回檔後持有 `days` 天的統計。
    pub fn forward_for(&self, days: usize) -> Option<&ForwardStat> {
        self.forward.iter().find(|stat| stat.days == days)
    }

    /// 任意一天進場持有 `days` 天的統計。
    pub fn baseline_for(&self, days: usize) -> Option<&ForwardStat> {
        self.baseline.iter().find(|stat| stat.days == days)
    }
}

/// 由新到舊的 `(日期, 收盤)` 統計回檔達 `level`% 之後的報酬；已完成的次數少於 [`MIN_EPISODES`] 時回 `None`。
pub fn history(points: &[(Date, f64)], level: u32) -> Option<DrawdownHistory> {
    let series: Vec<(Date, f64)> = points
        .iter()
        .rev()
        .copied()
        .filter(|(_, close)| *close > 0.0)
        .collect();
    let since = series.first()?.0;
    let closes: Vec<f64> = series.iter().map(|(_, close)| *close).collect();
    let starts = episode_starts(&closes, f64::from(level));
    let last = closes.len() - 1;
    let episodes = starts.iter().filter(|&&start| start < last).count();
    if episodes < MIN_EPISODES {
        return None;
    }
    let all_days: Vec<usize> = (0..closes.len()).collect();
    let further: Vec<f64> = starts
        .iter()
        .filter(|&&start| start + FURTHER_DAYS <= last)
        .map(|&start| {
            let lowest = closes[start + 1..=start + FURTHER_DAYS]
                .iter()
                .copied()
                .fold(f64::INFINITY, f64::min);
            percent(closes[start], lowest)
        })
        .collect();
    Some(DrawdownHistory {
        level,
        since,
        episodes,
        forward: HORIZONS
            .iter()
            .filter_map(|&days| forward(&closes, &starts, days))
            .collect(),
        baseline: HORIZONS
            .iter()
            .filter_map(|&days| forward(&closes, &all_days, days))
            .collect(),
        further_average: (!further.is_empty())
            .then(|| further.iter().sum::<f64>() / further.len() as f64),
    })
}

/// 由舊到新的收盤中，每段回檔第一次跌破 `level`% 的位置。
fn episode_starts(closes: &[f64], level: f64) -> Vec<usize> {
    let mut starts = Vec::new();
    let mut armed = true;
    for (index, &close) in closes.iter().enumerate() {
        let window = &closes[index.saturating_sub(WEEKS_52_DAYS - 1)..=index];
        let high = window.iter().copied().fold(f64::MIN, f64::max);
        let drawdown = percent(high, close);
        // 剛好跌到門檻會算成 -9.999…，補回浮點誤差（與通知的級距判斷一致）。
        if armed && drawdown <= -level + 1e-9 {
            starts.push(index);
            armed = false;
        } else if !armed && drawdown > -REARM_PERCENT {
            armed = true;
        }
    }
    starts
}

/// 從 `starts` 各點收盤進場、持有 `days` 天的報酬；沒有任何完整樣本回 `None`。
fn forward(closes: &[f64], starts: &[usize], days: usize) -> Option<ForwardStat> {
    let returns: Vec<f64> = starts
        .iter()
        .filter_map(|&start| {
            closes
                .get(start + days)
                .map(|&end| percent(closes[start], end))
        })
        .collect();
    if returns.is_empty() {
        return None;
    }
    let positive = returns.iter().filter(|&&value| value > 0.0).count();
    Some(ForwardStat {
        days,
        samples: returns.len(),
        average: returns.iter().sum::<f64>() / returns.len() as f64,
        positive_rate: positive as f64 * 100.0 / returns.len() as f64,
    })
}

/// 由 `from` 到 `to` 的變化（%）。
fn percent(from: f64, to: f64) -> f64 {
    (to / from - 1.0) * 100.0
}

#[cfg(test)]
mod tests;
