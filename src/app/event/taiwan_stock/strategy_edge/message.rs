//! 策略優勢檢查的告警訊息、每週摘要文字與日誌。

use super::{EdgeRecord, EdgeWindow, RECENT_MONTHS, SLIPPAGE_BPS, Verdict, verdict};

/// 百分比文字（兩位小數）；沒有為「—」。
fn percent(value: Option<f64>) -> String {
    value.map_or_else(|| "—".to_owned(), |value| format!("{value:.2}%"))
}

/// 一段期間的摘要文字：`近 24 個月（2024-10-28～2026-10-27，20 個偏移）：策略 X%／0050 Y%，勝 0050 偏移 Z%`。
pub fn window_text(label: &str, window: &EdgeWindow) -> String {
    format!(
        "{label}（{}～{}，{} 個偏移）：策略 {}／0050 {}，勝 0050 偏移 {}",
        window.from,
        window.to,
        window.offsets,
        percent(window.median_return),
        percent(window.etf_median_return),
        beat_rate(window)
    )
}

/// 近期一段的標籤。
fn recent_label() -> String {
    format!("近 {RECENT_MONTHS} 個月")
}

/// 全期一段的標籤。
fn full_label(window: &EdgeWindow) -> String {
    format!("{} 起", window.from.year())
}

/// 優勢轉弱的告警內容。
pub fn alert_message(record: &EdgeRecord, reasons: &[String]) -> String {
    let mut lines = vec![
        format!("{}：{}", record.display_name(), reasons.join("；")),
        window_text(&recent_label(), &record.recent),
    ];
    if let Some(full) = &record.full {
        lines.push(window_text(&full_label(full), full));
    }
    lines.push(format!(
        "成交假設：次日開盤＋{SLIPPAGE_BPS} bps，換股日偏移的中位數"
    ));
    lines.push(
        "依 10-25 決議建議停用此策略的換股通知（strategy_preset.alert）；不會自動停用。".to_owned(),
    );
    lines.push("僅供參考，不構成投資建議，亦不會自動下單。".to_owned());
    lines.join("\n")
}

/// 每週市場摘要的策略優勢各行（開頭為空行）；沒有紀錄回空。
pub fn weekly_lines(records: &[EdgeRecord]) -> Vec<String> {
    let Some(first) = records.first() else {
        return Vec::new();
    };
    let mut lines = vec![
        String::new(),
        format!(
            "策略優勢（{} 檢查，次日開盤＋{SLIPPAGE_BPS} bps，換股日偏移中位數）",
            first.checked
        ),
    ];
    for record in records.iter().filter(|record| record.alert) {
        lines.push(format!(
            "• {}{} {}",
            mark(&record.recent),
            record.display_name(),
            window_text(&recent_label(), &record.recent)
        ));
        if let Some(full) = &record.full {
            lines.push(format!(
                "• {} {}",
                record.display_name(),
                window_text(&full_label(full), full)
            ));
        }
    }
    let mut paper: Vec<&EdgeRecord> = records.iter().filter(|record| !record.alert).collect();
    if !paper.is_empty() {
        // 缺數字的排最後。
        paper.sort_by(|a, b| {
            let gap = |record: &EdgeRecord| gap(&record.recent).unwrap_or(f64::NEG_INFINITY);
            gap(b).total_cmp(&gap(a))
        });
        lines.push(format!("紙上追蹤（不通知），近 {RECENT_MONTHS} 個月："));
        lines.extend(paper.into_iter().map(paper_line));
    }
    lines
}

/// 近期轉弱的記號。
fn mark(window: &EdgeWindow) -> &'static str {
    match verdict(window) {
        Verdict::Weakened(_) => "⚠️ ",
        Verdict::Holds | Verdict::Unknown => "",
    }
}

/// 策略年化中位數減 0050（百分點）；缺數字為 `None`。
fn gap(window: &EdgeWindow) -> Option<f64> {
    Some(window.median_return? - window.etf_median_return?)
}

/// 紙上追蹤的策略一行：`• 費雪：策略 X%／0050 Y%（差 Z），勝 0050 偏移 W%`。
fn paper_line(record: &EdgeRecord) -> String {
    let window = &record.recent;
    let gap = gap(window).map_or_else(String::new, |gap| format!("（差 {gap:+.2}）"));
    format!(
        "• {}{}：策略 {}／0050 {}{gap}，勝 0050 偏移 {}",
        mark(window),
        record.display_name(),
        percent(window.median_return),
        percent(window.etf_median_return),
        beat_rate(window)
    )
}

/// 勝 0050 的偏移比例文字；沒有為「—」。
fn beat_rate(window: &EdgeWindow) -> String {
    window
        .beat_rate
        .map_or_else(|| "—".to_owned(), |rate| format!("{:.0}%", rate * 100.0))
}

/// 優勢轉弱的策略各一則告警（標題、內容）；紙上追蹤的策略不告警。
pub fn alerts(records: &[EdgeRecord]) -> Vec<(String, String)> {
    records
        .iter()
        .filter(|record| record.alert)
        .filter_map(|record| match verdict(&record.recent) {
            Verdict::Weakened(reasons) => Some((
                format!("策略優勢轉弱：{}", record.display_name()),
                alert_message(record, &reasons),
            )),
            Verdict::Holds | Verdict::Unknown => None,
        })
        .collect()
}

/// 每筆紀錄一行 info（判斷不了的另記 warn）。
pub(super) fn log_records(records: &[EdgeRecord]) {
    for record in records {
        let mut text = window_text(&recent_label(), &record.recent);
        if let Some(full) = &record.full {
            text.push('；');
            text.push_str(&window_text(&full_label(full), full));
        }
        match verdict(&record.recent) {
            Verdict::Holds => tracing::info!("策略優勢檢查 {}：{text}", record.display_name()),
            Verdict::Weakened(_) => {
                tracing::warn!("策略優勢檢查 {}（轉弱）：{text}", record.display_name())
            }
            Verdict::Unknown => {
                let name = record.display_name();
                tracing::warn!("策略優勢檢查 {}（缺數字無法判斷）：{text}", name)
            }
        }
    }
}
