//! # 大盤趨勢變化通知
//!
//! 每個交易日 15:30（15:00 收盤事件寫入加權指數之後）檢查加權指數當天是否站上或跌破
//! [`ALERT_MA_DAYS`] 日均線、均線排列是否改變（見 [`regime`]）、自 52 週高點的回檔是否第一次達
//! 10／15／20%…或收復高點（[`regime::drawdown_change`]；進到新的一級時附上 [`drawdown_history`] 算出的
//! 歷史參考：過去同一級回檔之後 20 日與一年的報酬、任意一天進場的基準），以及上市櫃站上 60 日均線的
//! 股票比例是否跨過 [`ALERT_BREADTH_PERCENT`]（見 [`breadth`]），有變化才發 Telegram；發送時一併
//! 附上當天的市場廣度與估值水位（[`valuation::level`]；官方本益比 17:30 才補齊，通知裡的估值多半是前一個
//! 交易日，行內標出日期）。最新一筆加權指數不是今天（休市或尚未寫入）就不發；市場廣度或估值讀取失敗、
//! 沒有資料時只略過那一行。
//!
//! 條件選股回測的大盤濾網（`market_filter_ma`）與市場廣度濾網（`market_filter_breadth`）也是看
//! 這兩件事，這則通知讓環境轉換當天就知道。

use crate::core::util::datetime::today;
use jiff::civil::Date;
use std::fmt::Write;

use anyhow::{Context, Result};

use crate::{
    core::{alert, util::text},
    domain::market_index::{
        breadth::{self, BreadthDay, BreadthQuery},
        drawdown_history::{self, DrawdownHistory},
        regime::{self, DrawdownChange, IndexCloseQuery, MarketRegime},
        valuation::{self, MarketValuationRepository, ValuationLevel},
    },
    infra::database::repository::{
        market_index::PgMarketIndexRepository, market_valuation::PgMarketValuationRepository,
    },
};

/// 估值水位附帶幾個交易日前的本益比中位數。
const VALUATION_BEFORE_DAYS: usize = 5;

/// 要通知穿越的均線天數。
const ALERT_MA_DAYS: [u16; 2] = [60, 240];

/// 站上 60 日均線的股票比例（%）跨過這條線就通知；回測時 60 日均線濾網再加上市場廣度 30% 的
/// 濾網效果最好，與 `market_filter_breadth` 一樣以「不低於」算通過。
const ALERT_BREADTH_PERCENT: f64 = 30.0;

/// 回檔歷史參考讀取的加權指數筆數上限（2000 年起約 6,700 筆）。
const HISTORY_LIMIT: usize = 20_000;

/// 排程入口：今天加權指數有穿越均線或排列改變就發通知。
///
/// # Errors
///
/// 讀取加權指數失敗時回傳錯誤。
pub async fn execute() -> Result<()> {
    let today = today();
    if let Some(message) = run(
        &PgMarketIndexRepository::new(),
        &PgMarketValuationRepository::new(),
        today,
    )
    .await?
    {
        alert::notify_market(alert::Topic::MarketRegime, &message).await;
    }
    Ok(())
}

/// 讀取加權指數、市場廣度與估值水位並組出訊息；最新一筆不是 `today` 或沒有變化時回 `None`。
async fn run(
    index: &(impl IndexCloseQuery + BreadthQuery),
    valuation_repo: &impl MarketValuationRepository,
    today: Date,
) -> Result<Option<String>> {
    let points = regime::load_taiex(index, Some(today))
        .await
        .context("load TAIEX closes for market regime alert failed")?;
    let latest = points.first().map(|(date, _)| *date);
    if latest != Some(today) {
        tracing::info!("大盤趨勢變化：最新加權指數為 {latest:?}，不是今天 {today}，略過");
        return Ok(None);
    }
    let breadth = match index.fetch_breadth(Some(today), 2).await {
        Ok(days) if days.first().is_some_and(|day| day.date == today) => days,
        Ok(_) => Vec::new(),
        Err(error) => {
            tracing::warn!("大盤趨勢變化：讀取市場廣度失敗，略過廣度：{error:?}");
            Vec::new()
        }
    };
    let level = valuation::level(valuation_repo, today, VALUATION_BEFORE_DAYS)
        .await
        .unwrap_or_else(|why| {
            tracing::warn!("大盤趨勢變化：讀取估值水位失敗，略過估值：{why:#}");
            None
        });
    let history = match regime::drawdown_change(&points) {
        Some(DrawdownChange::Deeper { level, .. }) => drawdown_reference(index, today, level).await,
        _ => None,
    };
    Ok(build_message(
        &points,
        &breadth,
        level.as_ref(),
        history.as_ref(),
    ))
}

/// 讀取加權指數全部歷史，算出回檔達 `level`% 的歷史參考；讀取失敗或次數不足時回 `None`（只略過那一行）。
async fn drawdown_reference(
    index: &impl IndexCloseQuery,
    today: Date,
    level: u32,
) -> Option<DrawdownHistory> {
    match index
        .fetch_index_closes(regime::TAIEX, Some(today), HISTORY_LIMIT)
        .await
    {
        Ok(points) => drawdown_history::history(&points, level),
        Err(error) => {
            tracing::warn!("大盤趨勢變化：讀取加權指數歷史失敗，略過回檔參考：{error:?}");
            None
        }
    }
}

/// 由新到舊的收盤與市場廣度組出訊息：最新一天穿越 [`ALERT_MA_DAYS`] 日均線、排列和前一天不同、
/// 回檔幅度進到更深一級（或收復高點）、或站上 60 日均線的比例跨過 [`ALERT_BREADTH_PERCENT`]；都沒有時回 `None`。`breadth` 為今天與
/// 前一個交易日的統計（由新到舊），沒有時不看廣度；`valuation` 與回檔的歷史參考 `history` 只附在訊息裡，
/// 不影響是否發送。
fn build_message(
    points: &[(Date, f64)],
    breadth: &[BreadthDay],
    valuation: Option<&ValuationLevel>,
    history: Option<&DrawdownHistory>,
) -> Option<String> {
    let today = regime::regime(points)?;
    let previous = regime::regime(points.get(1..)?);
    let crosses: Vec<_> = ALERT_MA_DAYS
        .iter()
        .flat_map(|&days| regime::crosses(points, days, 1))
        .collect();
    let alignment_change = previous
        .as_ref()
        .filter(|previous| previous.alignment != today.alignment);
    let breadth = breadth_change(breadth);
    let breadth_crossed = breadth.is_some_and(|(now, before)| {
        (now >= ALERT_BREADTH_PERCENT) != (before >= ALERT_BREADTH_PERCENT)
    });
    let drawdown = regime::drawdown_change(points);
    if crosses.is_empty() && alignment_change.is_none() && !breadth_crossed && drawdown.is_none() {
        return None;
    }

    let mut lines = vec![format!(
        "加權指數收盤 {:.2}（{}）",
        today.close,
        today
            .change_percent
            .map_or_else(|| "—".to_owned(), |value| format!("{value:+.2}%"))
    )];
    lines.extend(drawdown.as_ref().map(drawdown_line));
    lines.extend(history.and_then(history_line));
    for cross in &crosses {
        lines.extend(cross_line(
            &today,
            previous.as_ref(),
            cross.days,
            cross.above,
        ));
    }
    if let Some(previous) = alignment_change {
        lines.push(format!(
            "• 均線排列：{} → {}",
            previous.alignment.label(),
            today.alignment.label()
        ));
    }
    if let Some((now, before)) = breadth {
        lines.push(breadth_line(now, before));
    }
    if let Some(level) = valuation
        && let Some(summary) = level.summary()
    {
        lines.push(format!(
            "• 估值水位 {}：{summary}",
            level.date.strftime("%m-%d")
        ));
    }

    let mut message = String::with_capacity(256);
    let _ = writeln!(
        &mut message,
        "{}",
        text::escape_markdown_v2(format!("大盤趨勢變化︰{}", today.date))
    );
    for line in lines {
        let _ = writeln!(&mut message, "{}", text::escape_markdown_v2(line));
    }
    let _ = writeln!(
        &mut message,
        "\n{}",
        text::escape_markdown_v2("＊只描述價格與均線的位置，不代表後續走勢")
    );
    Some(message)
}

/// 回檔幅度的一行。
fn drawdown_line(change: &DrawdownChange) -> String {
    match change {
        DrawdownChange::Deeper {
            level,
            drawdown_percent,
            high,
            high_date,
        } => format!(
            "• 自 52 週高點 {high:.2}（{}）回檔 {drawdown_percent:.2}%，首次達 {level}%",
            high_date.strftime("%m-%d")
        ),
        DrawdownChange::Recovered {
            high,
            high_date,
            deepest_percent,
        } => format!(
            "• 收復 52 週高點 {high:.2}（{}），這段最深回檔 {deepest_percent:.2}%",
            high_date.strftime("%m-%d")
        ),
    }
}

/// 回檔歷史參考的一行：之後 20 日與一年的平均報酬、上漲比例，任意一天進場一年的報酬當基準，及之後一年內的再跌幅度。
fn history_line(history: &DrawdownHistory) -> Option<String> {
    let stat = |stat: &drawdown_history::ForwardStat| {
        format!("{:+.1}%（上漲 {:.0}%）", stat.average, stat.positive_rate)
    };
    let short = history.forward_for(20)?;
    let mut line = format!(
        "• 歷史參考：{} 年起回檔達 {}% 共 {} 次，之後 20 日平均 {}",
        history.since.year(),
        history.level,
        history.episodes,
        stat(short)
    );
    if let Some(year) = history.forward_for(250) {
        let _ = write!(line, "、一年平均 {}", stat(year));
    }
    if let Some(base) = history.baseline_for(250) {
        let _ = write!(line, "；任意一天進場一年平均 {}", stat(base));
    }
    if let Some(further) = history.further_average {
        // 之後一年的最低點高於進場價時沒有再跌，顯示 0（避免印出 -0.0）。
        let drop = if further < 0.0 { -further } else { 0.0 };
        let _ = write!(line, "；之後一年內平均再跌 {drop:.1}%");
    }
    Some(line)
}

/// 今天與前一個交易日站上 60 日均線的股票比例（%）；任一天沒有統計為 `None`。
fn breadth_change(days: &[BreadthDay]) -> Option<(f64, f64)> {
    let summary = breadth::summarize(days, 1)?;
    Some((
        summary.above_ma60_percent?,
        summary.above_ma60_percent_before?,
    ))
}

/// 市場廣度的一行：今天與前一日的比例，跨過 [`ALERT_BREADTH_PERCENT`] 時註明方向。
fn breadth_line(now: f64, before: f64) -> String {
    let mut line = format!("• 市場廣度：站上 60 日均線的股票 {now:.2}%（前一日 {before:.2}%）");
    let threshold = ALERT_BREADTH_PERCENT;
    match (now >= threshold, before >= threshold) {
        (true, false) => {
            let _ = write!(&mut line, "，回到 {threshold:.0}% 以上");
        }
        (false, true) => {
            let _ = write!(&mut line, "，跌破 {threshold:.0}%");
        }
        _ => {}
    }
    line
}

/// 穿越 `days` 日均線的一行；60 日均線另附穿越前連續在另一側的交易日數。
fn cross_line(
    today: &MarketRegime,
    previous: Option<&MarketRegime>,
    days: u16,
    above: bool,
) -> Option<String> {
    let status = today.moving_average(days)?;
    let (value, distance) = (status.value?, status.distance_percent?);
    let (action, side, other_side) = if above {
        ("站上", "上方", "下方")
    } else {
        ("跌破", "下方", "上方")
    };
    let mut line = format!(
        "• {action} {days} 日均線 {value:.2}（收盤在{side} {:.2}%）",
        distance.abs()
    );
    if days == 60
        && let Some(count) = previous.and_then(|previous| previous.days_on_side_of_ma60)
    {
        let _ = write!(&mut line, "，之前連續 {count} 個交易日在{other_side}");
    }
    Some(line)
}

#[cfg(test)]
mod tests;
