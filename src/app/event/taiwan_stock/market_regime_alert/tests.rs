//! 大盤趨勢變化通知的測試：穿越、排列改變、市場廣度跨過門檻、沒有變化、不是今天與查詢失敗。

use crate::core::util::datetime::ymd;
use anyhow::anyhow;
use async_trait::async_trait;
use jiff::ToSpan;
use jiff::civil::Date;

use super::*;

fn day(d: u32) -> Date {
    ymd(2026, 10, d).expect("合法日期")
}

fn esc(line: &str) -> String {
    text::escape_markdown_v2(line)
}

/// 由新到舊的收盤，最新一天為 2026-10-16。
fn series(closes: &[f64]) -> Vec<(Date, f64)> {
    closes
        .iter()
        .enumerate()
        .map(|(offset, close)| (day(16) - (offset as i64).days(), *close))
        .collect()
}

/// 最新一天跌到 100、前一天 400，再之前往前每天高 1：當天跌破 20／60 日均線；
/// 只有 102 天，240 日均線資料不足、排列兩天都是糾結。
fn breakdown() -> Vec<(Date, f64)> {
    let mut closes = vec![100.0, 400.0];
    closes.extend((2..102u32).map(|offset| 200.0 + f64::from(offset)));
    series(&closes)
}

/// 最新一天漲到 1000、前一天 250（跌破 20 日均線，排列糾結），再之前一路上漲：
/// 當天站上 60 日均線，排列轉為多頭。
fn breakout() -> Vec<(Date, f64)> {
    let mut closes = vec![1000.0, 250.0];
    closes.extend((2..300u32).map(|offset| 300.0 - f64::from(offset)));
    series(&closes)
}

/// 跌破 60 日均線：附均線值、距離與之前在上方的天數；20 日均線不在通知範圍。
#[test]
fn build_message_reports_breakdown() {
    let message = build_message(&breakdown(), &[], None, None).expect("有跌破");
    for line in [
        "大盤趨勢變化︰2026-10-16",
        "加權指數收盤 100.00（-75.00%）",
        "• 跌破 60 日均線 231.15（收盤在下方 56.74%），之前連續 1 個交易日在上方",
        "＊只描述價格與均線的位置，不代表後續走勢",
    ] {
        assert!(message.contains(&esc(line)), "缺少 {line}：{message}");
    }
    assert!(!message.contains("20 日"), "{message}");
    assert!(!message.contains("均線排列"), "{message}");
}

/// 站上 60 日均線並轉為多頭排列。
#[test]
fn build_message_reports_breakout_and_alignment() {
    let message = build_message(&breakout(), &[], None, None).expect("有站上");
    for line in [
        "加權指數收盤 1000.00（+300.00%）",
        "• 站上 60 日均線 281.35（收盤在上方 255.43%），之前連續 1 個交易日在下方",
        "• 均線排列：均線糾結 → 多頭排列",
    ] {
        assert!(message.contains(&esc(line)), "缺少 {line}：{message}");
    }
    assert!(!message.contains("240 日"), "{message}");
}

/// 一路上漲沒有穿越、排列不變，或只有一天：不發。
#[test]
fn build_message_skips_without_change() {
    let closes: Vec<f64> = (0..300).map(|offset| 300.0 - f64::from(offset)).collect();
    assert!(build_message(&series(&closes), &[], None, None).is_none());
    assert!(build_message(&series(&[100.0]), &[], None, None).is_none());
    assert!(build_message(&[], &[], None, None).is_none());
}

/// 一路上漲、沒有穿越也沒有排列改變的收盤。
fn steady() -> Vec<(Date, f64)> {
    let closes: Vec<f64> = (0..300).map(|offset| 300.0 - f64::from(offset)).collect();
    series(&closes)
}

/// 站上 60 日均線的家數為 `above`（共 100 家）的一天。
fn breadth_day(d: u32, above: i32) -> BreadthDay {
    BreadthDay {
        date: day(d),
        above_ma20: 0,
        below_ma20: 0,
        above_ma60: above,
        below_ma60: 100 - above,
        above_ma240: 0,
        below_ma240: 0,
        new_high: 0,
        new_low: 0,
    }
}

/// 加權指數沒有變化，但市場廣度跨過 30%：跌破、回到都發；剛好 30% 算在線上。
#[test]
fn build_message_reports_breadth_cross() {
    let message = build_message(
        &steady(),
        &[breadth_day(16, 28), breadth_day(15, 31)],
        None,
        None,
    )
    .expect("廣度跌破 30%");
    let line = "• 市場廣度：站上 60 日均線的股票 28.00%（前一日 31.00%），跌破 30%";
    assert!(message.contains(&esc(line)), "{message}");
    assert!(!message.contains("均線排列"), "{message}");

    let message = build_message(
        &steady(),
        &[breadth_day(16, 30), breadth_day(15, 29)],
        None,
        None,
    )
    .expect("廣度回到 30%");
    assert!(
        message.contains(&esc("（前一日 29.00%），回到 30% 以上")),
        "{message}"
    );

    // 都在線的同一側：不發。
    assert!(
        build_message(
            &steady(),
            &[breadth_day(16, 45), breadth_day(15, 52)],
            None,
            None
        )
        .is_none()
    );
    assert!(build_message(&steady(), &[breadth_day(16, 20)], None, None).is_none());
}

/// 因加權指數穿越而發送時附上當天廣度，沒有跨過門檻就不註明方向。
#[test]
fn build_message_appends_breadth() {
    let message = build_message(
        &breakdown(),
        &[breadth_day(16, 45), breadth_day(15, 52)],
        None,
        None,
    )
    .expect("有跌破");
    let line = "• 市場廣度：站上 60 日均線的股票 45.00%（前一日 52.00%）";
    assert!(message.contains(&format!("{}\n", esc(line))), "{message}");
}

/// 穿越的那條均線沒有值時不列（防禦用；正常穿越一定有均線）。
#[test]
fn cross_line_needs_moving_average() {
    let today = regime::regime(&series(&[100.0])).expect("有資料");
    assert!(cross_line(&today, None, 60, true).is_none());
    assert!(cross_line(&today, None, 10, true).is_none());
}

/// 回傳固定收盤與市場廣度的假倉儲；`fail` 時收盤查詢失敗、`breadth_fail` 時廣度查詢失敗。
struct FakeIndex {
    points: Vec<(Date, f64)>,
    fail: bool,
    /// 只讓回檔歷史參考（讀 [`HISTORY_LIMIT`] 筆）的查詢失敗。
    history_fail: bool,
    breadth: Vec<BreadthDay>,
    breadth_fail: bool,
}

impl FakeIndex {
    fn new(points: Vec<(Date, f64)>) -> Self {
        Self {
            points,
            fail: false,
            history_fail: false,
            breadth: Vec::new(),
            breadth_fail: false,
        }
    }
}

#[async_trait]
impl BreadthQuery for FakeIndex {
    async fn fetch_breadth(&self, until: Option<Date>, limit: usize) -> Result<Vec<BreadthDay>> {
        if self.breadth_fail {
            return Err(anyhow!("stats down"));
        }
        Ok(self
            .breadth
            .iter()
            .copied()
            .filter(|day| until.is_none_or(|until| day.date <= until))
            .take(limit)
            .collect())
    }
}

#[async_trait]
impl IndexCloseQuery for FakeIndex {
    async fn fetch_index_closes(
        &self,
        category: &str,
        until: Option<Date>,
        limit: usize,
    ) -> Result<Vec<(Date, f64)>> {
        assert_eq!(category, regime::TAIEX);
        if self.fail || (self.history_fail && limit == HISTORY_LIMIT) {
            return Err(anyhow!("index down"));
        }
        Ok(self
            .points
            .iter()
            .copied()
            .filter(|(date, _)| until.is_none_or(|until| *date <= until))
            .collect())
    }
}

/// 今天有資料才組訊息；最新一筆不是今天（休市、尚未寫入）不發；查詢失敗回錯誤。
#[tokio::test]
async fn run_requires_today() {
    let fake = FakeIndex::new(breakdown());
    assert!(
        run(&fake, &FakeValuation::default(), day(16))
            .await
            .expect("查詢成功")
            .is_some()
    );
    // 10-17 沒有資料：最新一筆是 10-16，不發。
    assert!(
        run(&fake, &FakeValuation::default(), day(17))
            .await
            .expect("查詢成功")
            .is_none()
    );
    let empty = FakeIndex::new(Vec::new());
    assert!(
        run(&empty, &FakeValuation::default(), day(16))
            .await
            .expect("查詢成功")
            .is_none()
    );
    let failing = FakeIndex {
        fail: true,
        ..FakeIndex::new(Vec::new())
    };
    assert!(
        run(&failing, &FakeValuation::default(), day(16))
            .await
            .is_err()
    );
}

/// 只有今天的廣度才看；廣度跨過門檻就發、讀取失敗只略過廣度。
#[tokio::test]
async fn run_reads_today_breadth() {
    let crossing = FakeIndex {
        breadth: vec![breadth_day(16, 28), breadth_day(15, 31)],
        ..FakeIndex::new(steady())
    };
    let message = run(&crossing, &FakeValuation::default(), day(16))
        .await
        .expect("查詢成功");
    assert!(message.is_some_and(|message| message.contains("跌破 30%")));

    // 最新的統計是 10-15（今天還沒寫入）：不看廣度，加權指數沒變化就不發。
    let stale = FakeIndex {
        breadth: vec![breadth_day(15, 28), breadth_day(14, 31)],
        ..FakeIndex::new(steady())
    };
    assert!(
        run(&stale, &FakeValuation::default(), day(16))
            .await
            .expect("查詢成功")
            .is_none()
    );

    let failing = FakeIndex {
        breadth_fail: true,
        ..FakeIndex::new(breakdown())
    };
    let message = run(&failing, &FakeValuation::default(), day(16))
        .await
        .expect("廣度失敗不影響通知");
    assert!(message.is_some_and(|message| !message.contains("市場廣度")));
}

/// 回傳固定每日估值的假倉儲；`fail` 時查詢失敗。
#[derive(Default)]
struct FakeValuation {
    days: Vec<valuation::MarketValuationDay>,
    fail: bool,
}

#[async_trait]
impl MarketValuationRepository for FakeValuation {
    async fn refresh_market_valuation(&self, _from: Date, _to: Date) -> Result<u64> {
        Ok(0)
    }

    async fn fetch_market_valuation(
        &self,
        market_id: i32,
        _from: Date,
        to: Date,
    ) -> Result<Vec<valuation::MarketValuationDay>> {
        assert_eq!(market_id, valuation::ALL_MARKETS);
        if self.fail {
            return Err(anyhow!("valuation down"));
        }
        Ok(self
            .days
            .iter()
            .filter(|day| day.date <= to)
            .cloned()
            .collect())
    }
}

/// 發送時附上估值水位（官方值還沒補齊時是前一個交易日，行內標日期）；讀取失敗只略過那一行，
/// 估值本身不會觸發通知。
#[tokio::test]
async fn run_appends_valuation_level() {
    // 10-09～10-15 的本益比中位數 15～21，最新 10-15 為 21（第 100 百分位）、5 日前 16。
    let days: Vec<_> = (9..=15u32)
        .map(|d| valuation::MarketValuationDay {
            date: day(d),
            median_pe: Some(f64::from(d) + 6.0),
            median_pb: Some(1.5),
            pe_samples: 1_000,
            pb_samples: 1_000,
        })
        .collect();
    let valuation = FakeValuation { days, fail: false };
    let message = run(&FakeIndex::new(breakdown()), &valuation, day(16))
        .await
        .expect("查詢成功")
        .expect("有跌破");
    let line = "• 估值水位 10-15：本益比中位數 21.00 倍（近 5 年第 100 百分位，5 日前 16.00 倍）、\
                股價淨值比中位數 1.50 倍（第 100 百分位）";
    assert!(message.contains(&format!("{}\n", esc(line))), "{message}");

    // 加權指數沒有變化時，估值再高也不發。
    assert!(
        run(&FakeIndex::new(steady()), &valuation, day(16))
            .await
            .expect("查詢成功")
            .is_none()
    );

    let failing = FakeValuation {
        days: Vec::new(),
        fail: true,
    };
    let message = run(&FakeIndex::new(breakdown()), &failing, day(16))
        .await
        .expect("估值失敗不影響通知");
    assert!(message.is_some_and(|message| !message.contains("估值水位")));
}

/// 排程入口：以今天讀大盤多空；測試環境沒有 Telegram adapter，只驗證不出錯。
#[tokio::test]
#[cfg_attr(
    not(feature = "integration-tests"),
    ignore = "需要外部服務（PostgreSQL），請加 --features integration-tests 執行"
)]
async fn execute_reads_today_regime() {
    dotenvy::dotenv().ok();
    if sqlx::query("SELECT 1")
        .execute(crate::infra::database::get_connection())
        .await
        .is_err()
    {
        println!("跳過 execute_reads_today_regime：無資料庫連接");
        return;
    }
    execute().await.expect("大盤多空通知不應失敗");
}

/// 只有回檔達到新的一級、沒有其他變化時也發；收復高點時註明最深回檔。
#[test]
fn build_message_reports_drawdown() {
    let message =
        build_message(&series(&[85.0, 91.0, 100.0]), &[], None, None).expect("回檔達 15%");
    let line = "• 自 52 週高點 100.00（10-14）回檔 15.00%，首次達 15%";
    assert!(message.contains(&esc(line)), "{message}");

    let message = build_message(&series(&[101.0, 80.0, 100.0]), &[], None, None).expect("收復高點");
    let line = "• 收復 52 週高點 100.00（10-14），這段最深回檔 20.00%";
    assert!(message.contains(&esc(line)), "{message}");

    assert!(build_message(&series(&[85.0, 85.0, 100.0]), &[], None, None).is_none());
}

/// 4 段回檔到 84（-16%）後收復，平盤 300 天，最後一天再跌到 84：由新到舊的序列與最後一天。
fn repeated_drawdowns() -> (Vec<(Date, f64)>, Date) {
    let mut closes = Vec::new();
    for _ in 0..4 {
        closes.extend(std::iter::repeat_n(100.0, 30));
        closes.extend([84.0, 84.0, 84.0, 100.0]);
    }
    closes.extend(std::iter::repeat_n(100.0, 300));
    closes.push(84.0);
    let start = jiff::civil::date(2020, 1, 1);
    let points: Vec<(Date, f64)> = closes
        .iter()
        .enumerate()
        .map(|(index, &close)| {
            let days = i64::try_from(index).expect("測試序列不會超過 i64");
            (start + jiff::Span::new().days(days), close)
        })
        .rev()
        .collect();
    let last = points[0].0;
    (points, last)
}

/// 回檔進到新的一級時附上歷史參考；讀取歷史失敗只略過那一行，仍發送。
#[tokio::test]
async fn run_appends_drawdown_history() {
    let (points, last) = repeated_drawdowns();
    let message = run(
        &FakeIndex::new(points.clone()),
        &FakeValuation::default(),
        last,
    )
    .await
    .expect("查詢成功")
    .expect("回檔達 15%");
    let line = "• 歷史參考：2020 年起回檔達 15% 共 4 次，之後 20 日平均 +19.0%（上漲 100%）、一年平均 +19.0%（上漲 100%）；任意一天進場一年平均";
    assert!(message.contains(&esc(line)), "{message}");
    assert!(
        message.contains(&esc("；之後一年內平均再跌 0.0%")),
        "{message}"
    );

    let failing = FakeIndex {
        history_fail: true,
        ..FakeIndex::new(points)
    };
    let message = run(&failing, &FakeValuation::default(), last)
        .await
        .expect("只有歷史查詢失敗")
        .expect("回檔達 15%");
    assert!(!message.contains("歷史參考"), "{message}");
}

/// 沒有 20 日樣本時不寫歷史參考；沒有一年資料時只寫 20 日。
#[test]
fn history_line_skips_missing_parts() {
    use crate::domain::market_index::drawdown_history::ForwardStat;
    let stat = |days| ForwardStat {
        days,
        samples: 3,
        average: 2.5,
        positive_rate: 66.7,
    };
    let mut history = DrawdownHistory {
        level: 10,
        since: jiff::civil::date(2000, 1, 4),
        episodes: 3,
        forward: vec![stat(20)],
        baseline: Vec::new(),
        further_average: None,
    };
    assert_eq!(
        history_line(&history).as_deref(),
        Some("• 歷史參考：2000 年起回檔達 10% 共 3 次，之後 20 日平均 +2.5%（上漲 67%）")
    );
    history.further_average = Some(-12.34);
    assert!(
        history_line(&history).is_some_and(|line| line.ends_with("；之後一年內平均再跌 12.3%"))
    );
    history.forward.clear();
    assert!(history_line(&history).is_none());
}
