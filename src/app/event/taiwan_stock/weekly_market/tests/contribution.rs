//! 每週持股摘要「本週持股損益」的測試。

use anyhow::Result;
use async_trait::async_trait;

use super::super::contribution::{contribution_week, lines};
use super::*;
use crate::domain::portfolio::contribution::{LotChange, PortfolioContributionQuery};
use crate::domain::portfolio::view::HoldingView;

/// 回固定批次（或錯誤）的替身，並記下查詢期間。
struct FakeLots {
    lots: Option<Vec<LotChange>>,
    asked: std::sync::Mutex<Option<(Date, Date)>>,
}

#[async_trait]
impl PortfolioContributionQuery for FakeLots {
    async fn fetch_lot_changes(
        &self,
        _view: &HoldingView,
        from: Date,
        to: Date,
    ) -> Result<Vec<LotChange>> {
        *self.asked.lock().expect("鎖") = Some((from, to));
        self.lots.clone().ok_or_else(|| anyhow!("db down"))
    }
}

fn lot(symbol: &str, name: &str, start: f64, end: f64) -> LotChange {
    LotChange {
        symbol: symbol.to_owned(),
        name: name.to_owned(),
        start_value: Some(start),
        end_value: Some(end),
        dividends: 0.0,
        sold: false,
    }
}

/// 期間為往前 7 天；合計、貢獻前三與拖累前三各一行，金額取整數加千分位。
#[tokio::test]
async fn week_contribution_lines() {
    let fake = FakeLots {
        lots: Some(vec![
            lot("2330", "台積電", 1_000_000.0, 1_052_345.4),
            lot("2317", "鴻海", 200_000.0, 203_000.0),
            lot("2454", "聯發科", 100_000.0, 100_400.0),
            lot("2412", "中華電", 100_000.0, 100_100.0),
            lot("1101", "台泥", 100_000.0, 98_000.0),
            lot("0050", "元大台灣50", 100_000.0, 100_000.0),
        ]),
        asked: std::sync::Mutex::new(None),
    };
    let summary = contribution_week(&fake, &HoldingView::default_household(), day(24))
        .await
        .expect("有批次");
    assert_eq!(*fake.asked.lock().expect("鎖"), Some((day(17), day(24))));
    let lines = lines(Some(&summary));
    assert_eq!(
        lines,
        [
            "💰 本週持股損益 +53,845 元（+3.37%）",
            "• 貢獻最多：2330 台積電 +52,345 元、2317 鴻海 +3,000 元、2454 聯發科 +400 元",
            "• 拖累最多：1101 台泥 -2,000 元",
        ]
    );

    let message = build_holdings_message(
        None,
        HoldingSection {
            contribution: Some(&summary),
            ..Default::default()
        },
        |symbol: &str| symbol.to_owned(),
    )
    .expect("有損益");
    assert!(
        message.contains(&esc("💰 本週持股損益 +53,845 元")),
        "{message}"
    );
}

/// 沒有負貢獻時不列拖累行；合計為 0 不帶正負號；期初價值為 0 時不列百分比。
#[test]
fn lines_skip_missing_parts() {
    use crate::domain::portfolio::contribution::summarize;

    assert!(lines(None).is_empty());
    let flat = summarize(vec![lot("2330", "台積電", 0.0, 0.0)]);
    assert_eq!(lines(Some(&flat)), ["💰 本週持股損益 0 元"]);
    let up = summarize(vec![lot("2330", "台積電", 100.0, 150.0)]);
    assert_eq!(
        lines(Some(&up)),
        [
            "💰 本週持股損益 +50 元（+50.00%）",
            "• 貢獻最多：2330 台積電 +50 元"
        ]
    );
}

/// 查詢失敗或沒有可算的批次時整段不列。
#[tokio::test]
async fn week_contribution_none_on_error_or_empty() {
    let failing = FakeLots {
        lots: None,
        asked: std::sync::Mutex::new(None),
    };
    let view = HoldingView::default_household();
    assert!(contribution_week(&failing, &view, day(24)).await.is_none());
    let empty = FakeLots {
        lots: Some(Vec::new()),
        asked: std::sync::Mutex::new(None),
    };
    assert!(contribution_week(&empty, &view, day(24)).await.is_none());
}
