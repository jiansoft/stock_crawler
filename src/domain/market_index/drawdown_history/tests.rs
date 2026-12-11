use super::*;

/// 由舊到新的收盤轉成由新到舊、從 2020-01-01 起每天一筆的序列。
fn points(closes: &[f64]) -> Vec<(Date, f64)> {
    let start = jiff::civil::date(2020, 1, 1);
    closes
        .iter()
        .enumerate()
        .map(|(index, &close)| {
            let days = i64::try_from(index).expect("測試序列不會超過 i64");
            (start + jiff::Span::new().days(days), close)
        })
        .rev()
        .collect()
}

/// 一段循環：在 100 停留 `flat` 天、跌到 88（-12%）、停 `low` 天、回到 100。
fn cycle(flat: usize, low: usize) -> Vec<f64> {
    let mut closes = vec![100.0; flat];
    closes.extend(std::iter::repeat_n(88.0, low));
    closes.push(100.0);
    closes
}

/// 同一段回檔反覆跌破門檻只算一次，回到 -5% 以內才重新計算；最後一天剛發生的不算進次數。
#[test]
fn counts_each_drawdown_once() {
    let mut closes = Vec::new();
    for _ in 0..4 {
        closes.extend(cycle(30, 3));
    }
    // 第 5 次回檔在最後一天才發生。
    closes.extend(std::iter::repeat_n(100.0, 30));
    closes.push(88.0);
    let history = history(&points(&closes), 10).expect("4 次已完成的回檔");
    assert_eq!(history.level, 10);
    assert_eq!(history.episodes, 4);
    assert_eq!(history.since, jiff::civil::date(2020, 1, 1));
    // 回檔第一天在 88，第 20 天在 100：+13.64%。
    let twenty = history.forward_for(20).expect("有 20 日樣本");
    assert_eq!(twenty.samples, 4);
    assert!((twenty.average - (100.0 / 88.0 - 1.0) * 100.0).abs() < 1e-9);
    assert_eq!(twenty.positive_rate, 100.0);
    assert!(history.forward_for(250).is_none(), "序列不到 250 天");
    assert!(
        history
            .baseline_for(20)
            .is_some_and(|stat| stat.samples == closes.len() - 20)
    );
    assert!(history.further_average.is_none());

    // 停在低點附近（-12%～-11%，一直沒回到 -5% 以內）不會重複計數。
    let mut stuck = vec![100.0; 30];
    stuck.extend([88.0, 89.0, 88.0, 89.0, 88.0]);
    assert_eq!(episode_starts(&stuck, 10.0), vec![30]);
}

/// 已完成的次數少於 [`MIN_EPISODES`] 或沒有資料時不提供參考；有完整 250 日時算出再跌幅度。
#[test]
fn needs_enough_episodes() {
    assert!(history(&points(&cycle(30, 3)), 10).is_none());
    assert!(history(&[], 10).is_none());

    let mut closes = Vec::new();
    for _ in 0..3 {
        closes.extend(cycle(30, 3));
    }
    closes.extend(std::iter::repeat_n(80.0, 260));
    let history = history(&points(&closes), 10).expect("4 次已完成的回檔");
    // 跌到 80（-20%）是第 4 次；前 3 次之後 250 日內最低都到 80（相對 88 為 -9.09%），第 4 次之後沒再跌。
    assert_eq!(history.episodes, 4);
    let further = history.further_average.expect("有完整觀察期");
    assert!((further - 3.0 * (80.0 / 88.0 - 1.0) * 100.0 / 4.0).abs() < 1e-9);
    assert_eq!(history.forward_for(250).map(|stat| stat.samples), Some(4));
    assert!(
        history
            .forward_for(250)
            .is_some_and(|stat| stat.positive_rate == 0.0)
    );
}
