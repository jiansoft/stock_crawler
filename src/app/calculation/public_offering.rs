//! 公開申購清單：申購狀態、參考市價、溢價差與報酬率、扣款日與還款日。
//!
//! 資料來源是證交所「公開申購公告－抽籤日程表」（[`crate::infra::crawler::twse::public`]），參考市價優先用興櫃的
//! 最新成交價（[`crate::infra::crawler::tpex::emerging_quote`]），不是興櫃股（如已上市公司增資）時改用資料庫最新收盤價。
//! 公告沒有扣款日與還款日，依券商作業慣例推算：申購截止日的次一營業日扣款，抽籤日的次一營業日
//! 退還未中籤款項（休市日取自證交所休市日表）。
//!
//! 三個來源都是外部網站，[`load`](crate::app::calculation::public_offering::load) 把它們合併快取
//! [`SOURCE_TTL`](crate::app::calculation::public_offering::SOURCE_TTL)，資料 API 不會每次都打。

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use jiff::ToSpan;
use jiff::civil::{Date, Weekday};
use once_cell::sync::Lazy;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use tokio::sync::Mutex;

use crate::infra::cache::SHARE;
use crate::infra::crawler::tpex::emerging_quote;
use crate::infra::crawler::twse::{self, public::Public};

/// 不列入申購清單的發行市場（公債不是一般投資人的股票申購）。
const EXCLUDED_MARKET: &str = "中央登錄公債";

/// 外部來源合併結果的快取期限。
pub(crate) const SOURCE_TTL: Duration = Duration::from_secs(5 * 60);

/// 每個外部來源的等待上限；資料 API 一般查詢的請求上限是 8 秒，三個來源並行抓取。
const SOURCE_TIMEOUT: Duration = Duration::from_secs(6);

/// 申購狀態。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OfferingStatus {
    /// 申購期間未到。
    Upcoming,
    /// 申購中。
    Open,
    /// 申購已截止，等待抽籤。
    AwaitingDraw,
    /// 已抽籤。
    Drawn,
}

impl OfferingStatus {
    /// API 使用的狀態代碼。
    pub fn code(self) -> &'static str {
        match self {
            Self::Upcoming => "upcoming",
            Self::Open => "open",
            Self::AwaitingDraw => "awaiting_draw",
            Self::Drawn => "drawn",
        }
    }

    /// 畫面與通知用的中文名稱。
    pub fn label(self) -> &'static str {
        match self {
            Self::Upcoming => "申購期間未到",
            Self::Open => "申購中",
            Self::AwaitingDraw => "待抽籤",
            Self::Drawn => "已抽籤",
        }
    }
}

/// 一檔公開申購與推算出的欄位。
#[derive(Debug, Clone, PartialEq)]
pub struct PublicOffering {
    /// 證交所公告的原始資料。
    pub public: Public,
    /// 申購狀態。
    pub status: OfferingStatus,
    /// 參考市價；興櫃與資料庫都沒有價格時為 `None`。
    pub reference_price: Option<Decimal>,
    /// 溢價差與報酬率；缺承銷價或參考市價時為 `None`。
    pub premium: Option<Premium>,
    /// 扣款日（申購截止日的次一營業日）。
    pub payment_date: Option<Date>,
    /// 未中籤退款日（抽籤日的次一營業日）。
    pub refund_date: Option<Date>,
}

/// 溢價差、溢價差報酬率與每件申購的預估價差。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Premium {
    /// 參考市價減承銷價（每股）。
    pub gap: Decimal,
    /// 溢價差除以承銷價（%），四捨五入到小數 2 位。
    pub percent: Decimal,
}

/// 外部來源合併後的內容。
#[derive(Debug, Clone, Default)]
pub(crate) struct Sources {
    /// 證交所公告。
    publics: Vec<Public>,
    /// 參考市價（代號 → 價格）：興櫃最新成交價，不是興櫃股時為資料庫最新收盤價。
    reference_prices: HashMap<String, Decimal>,
    /// 休市日（不含週末）。
    holidays: HashSet<Date>,
}

/// 依日期判斷申購狀態；缺申購起迄日時為 `None`（不列入清單）。
pub fn status(public: &Public, today: Date) -> Option<OfferingStatus> {
    let (start, end) = (public.offering_start_date?, public.offering_end_date?);
    let status = if today < start {
        OfferingStatus::Upcoming
    } else if today <= end {
        OfferingStatus::Open
    } else if public.drawing_date.is_none_or(|drawing| today < drawing) {
        OfferingStatus::AwaitingDraw
    } else {
        OfferingStatus::Drawn
    };
    Some(status)
}

/// 計算溢價差與報酬率（分母是承銷價，與券商申購頁相同）；任一價格缺漏或不是正數時為 `None`。
pub fn premium(
    offering_price: Option<Decimal>,
    reference_price: Option<Decimal>,
) -> Option<Premium> {
    let (offering, reference) = (offering_price?, reference_price?);
    if offering <= Decimal::ZERO || reference <= Decimal::ZERO {
        return None;
    }
    let gap = reference - offering;
    let percent = (gap / offering * dec!(100)).round_dp(2);
    Some(Premium { gap, percent })
}

/// `date` 之後的第一個營業日（跳過週末與 `holidays`）。
pub fn next_business_day(date: Date, holidays: &HashSet<Date>) -> Date {
    let mut day = date;
    loop {
        day = day.saturating_add(1.day());
        let weekend = matches!(day.weekday(), Weekday::Saturday | Weekday::Sunday);
        if !weekend && !holidays.contains(&day) {
            return day;
        }
    }
}

/// 整理申購清單：排除公債與缺申購起迄日的列，只留抽籤日（沒有時用申購截止日）在
/// `today - recent_days` 之後的項目，依申購開始日新到舊、代號排序。
fn build(sources: Sources, today: Date, recent_days: i32) -> Vec<PublicOffering> {
    let since = today.saturating_sub(i64::from(recent_days).days());
    let Sources {
        publics,
        reference_prices,
        holidays,
    } = sources;
    let mut offerings = Vec::with_capacity(publics.len());
    for public in publics {
        if public.market == EXCLUDED_MARKET {
            continue;
        }
        let Some(status) = status(&public, today) else {
            continue;
        };
        let last_day = public.drawing_date.or(public.offering_end_date);
        if last_day.is_some_and(|day| day < since) {
            continue;
        }
        let reference_price = reference_prices.get(&public.stock_symbol).copied();
        offerings.push(PublicOffering {
            premium: premium(public.offering_price, reference_price),
            payment_date: public
                .offering_end_date
                .map(|end| next_business_day(end, &holidays)),
            refund_date: public
                .drawing_date
                .map(|drawing| next_business_day(drawing, &holidays)),
            reference_price,
            status,
            public,
        });
    }
    offerings.sort_by(|a, b| {
        b.public
            .offering_start_date
            .cmp(&a.public.offering_start_date)
            .then_with(|| a.public.stock_symbol.cmp(&b.public.stock_symbol))
    });
    offerings
}

/// 取得申購清單（見 [`build`]）；外部來源走 [`SOURCE_TTL`] 的快取。
///
/// # Errors
///
/// 證交所公告讀不到時回傳錯誤；興櫃行情與休市日表讀不到時照常回傳（缺參考市價、只跳過週末）。
pub async fn load(today: Date, recent_days: i32) -> Result<Vec<PublicOffering>> {
    let sources = cached_sources(today).await?;
    Ok(build(sources, today, recent_days))
}

/// 快取中的來源與取得時間。同時間的請求共用一次抓取（鎖跨越抓取）。
static SOURCE_CACHE: Lazy<Mutex<Option<(Instant, Sources)>>> = Lazy::new(|| Mutex::new(None));

/// 讀快取；過期或沒有時重新抓取，抓取失敗不覆蓋舊快取。
async fn cached_sources(today: Date) -> Result<Sources> {
    let mut cache = SOURCE_CACHE.lock().await;
    if let Some((fetched_at, sources)) = cache.as_ref()
        && fetched_at.elapsed() < SOURCE_TTL
    {
        return Ok(sources.clone());
    }
    let sources = fetch_sources(today).await?;
    *cache = Some((Instant::now(), sources.clone()));
    Ok(sources)
}

/// 並行抓取三個外部來源；不是興櫃股的參考市價改用資料庫最新收盤價。
async fn fetch_sources(today: Date) -> Result<Sources> {
    let (publics, emerging, holidays) = tokio::join!(
        tokio::time::timeout(SOURCE_TIMEOUT, twse::public::visit_with_retry(&[])),
        tokio::time::timeout(SOURCE_TIMEOUT, emerging_quote::visit()),
        tokio::time::timeout(SOURCE_TIMEOUT, load_holidays(today)),
    );
    let publics = publics.context("公開申購公告逾時")??;
    let mut reference_prices: HashMap<String, Decimal> = match emerging {
        Ok(Ok(quotes)) => quotes
            .into_iter()
            .map(|quote| (quote.stock_symbol, quote.price))
            .collect(),
        Ok(Err(why)) => {
            tracing::warn!("興櫃行情讀取失敗，申購清單沒有興櫃參考市價: {why:#}");
            HashMap::new()
        }
        Err(_) => {
            tracing::warn!("興櫃行情讀取逾時，申購清單沒有興櫃參考市價");
            HashMap::new()
        }
    };
    for public in &publics {
        if reference_prices.contains_key(&public.stock_symbol) {
            continue;
        }
        if let Some(last) = SHARE.get_stock_last_price(&public.stock_symbol).await
            && last.closing_price > Decimal::ZERO
        {
            reference_prices.insert(public.stock_symbol.clone(), last.closing_price);
        }
    }
    Ok(Sources {
        publics,
        reference_prices,
        holidays: holidays.unwrap_or_default(),
    })
}

/// 今年與明年的休市日（推算的日期最多跨到明年初）；任一年讀不到時略過該年並記錄。
async fn load_holidays(today: Date) -> HashSet<Date> {
    let year = i32::from(today.year());
    let mut holidays = HashSet::new();
    for year in [year, year + 1] {
        match twse::holiday_schedule::visit_or_backup(year).await {
            Ok(schedule) => holidays.extend(schedule.into_iter().map(|holiday| holiday.date)),
            Err(why) => tracing::warn!("{year} 年休市日讀取失敗，扣款與還款日只跳過週末: {why:#}"),
        }
    }
    holidays
}

#[cfg(test)]
pub(crate) mod tests;
