use std::time::Duration;

use crate::core::util::datetime::TaipeiDateTime;
use anyhow::Result;
use jiff::ToSpan;
use jiff::civil::Date;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

// 通知改走 core::alert 抽象介面，infra 層不直接依賴 interfaces::bot（反向耦合）。
use crate::{core::alert, core::util, core::util::map::Keyable, infra::crawler::twse};

#[derive(Serialize, Deserialize, Default, Debug, Clone, PartialEq)]
struct PublicFormResponse {
    pub stat: Option<String>,
    pub date: String,
    pub title: String,
    pub fields: Vec<String>,
    pub data: Vec<Vec<String>>,
    pub notes: Vec<String>,
    pub total: i64,
}

#[derive(Serialize, Deserialize, Default, Debug, Clone, PartialEq)]
/// TWSE 公開申購頁面的單筆資料。
pub struct Public {
    /// 股票代號。
    pub stock_symbol: String,
    /// 股票名稱。
    pub stock_name: String,
    /// 發行市場
    pub market: String,
    /// 申購開始日
    pub offering_start_date: Option<Date>,
    /// 申購結束日
    pub offering_end_date: Option<Date>,
    /// 抽籤日期
    pub drawing_date: Option<Date>,
    /// 承銷價
    pub offering_price: Option<Decimal>,
    /// 承銷價是否已定案：取自「實際承銷價」時為 `true`；
    /// 申購期間實際承銷價多為「未訂出」，改取暫定的「承銷價」時為 `false`。
    pub offering_price_final: bool,
    /// 撥券日期（上市、上櫃日期，即匯入集保日）
    pub issue_date: Option<Date>,
    /// 承銷股數；優先取「實際承銷股數」，無法解析時改取「承銷股數」。
    pub underwriting_shares: Option<i64>,
    /// 主辦券商。
    pub lead_underwriter: String,
    /// 每件申購股數。
    pub subscription_shares: Option<i64>,
    /// 總合格件數；抽籤前為 0，整理時轉成 `None`。
    pub qualified_applications: Option<i64>,
    /// 中籤率（%）；抽籤前為 0，整理時轉成 `None`。
    pub winning_rate: Option<Decimal>,
}

impl Keyable for Public {
    fn key(&self) -> String {
        self.stock_symbol.clone()
    }

    fn key_with_prefix(&self) -> String {
        format!("Public:{}", self.key())
    }
}

impl Public {
    /// 建立一筆公開申購資料並套用預設值。
    pub fn new(stock_symbol: String, stock_name: String, market: String) -> Self {
        Self {
            stock_symbol,
            stock_name,
            market,
            offering_start_date: Default::default(),
            offering_end_date: Default::default(),
            drawing_date: Default::default(),
            offering_price: Default::default(),
            offering_price_final: false,
            issue_date: Default::default(),
            underwriting_shares: Default::default(),
            lead_underwriter: Default::default(),
            subscription_shares: Default::default(),
            qualified_applications: Default::default(),
            winning_rate: Default::default(),
        }
    }
}

/// 整次抓取失敗後，各次重試前的等待時間。
///
/// 證交所網站在早上 08:00 前後偶爾短暫異常：2026-12-01 08:04 連線逾時（網路層重試 3 次仍失敗）、
/// 2026-12-07 08:04 回 404，幾秒後同一網址即恢復正常。HTTP 層對 4xx／5xx 不重試，
/// 所以在這裡整次重抓；總等待約 2 分鐘，避免拖長關機等待。
const RETRY_DELAYS: [Duration; 3] = [
    Duration::from_secs(20),
    Duration::from_secs(40),
    Duration::from_secs(60),
];

/// 抓取近期公開申購資料。
///
/// 來源為 TWSE `publicForm` JSON API。函式會將回應中的民國日期轉成西元日期，
/// 並整理為 `Public` 結構清單。整次抓取失敗時依 [`RETRY_DELAYS`] 間隔重試。
///
/// # Errors
///
/// 重試用盡後，HTTP 請求或 JSON 解析仍失敗時回傳最後一次的錯誤。
pub async fn visit() -> Result<Vec<Public>> {
    visit_with_retry(&RETRY_DELAYS).await
}

/// 抓取近期公開申購資料；整次抓取失敗時依 `delays` 逐一等待後重抓。
///
/// 排程提醒用 [`visit`]（約 2 分鐘的重試）；資料 API 有 8 秒的請求上限，傳空的 `delays` 不重試。
///
/// # Errors
///
/// 第一次請求與所有重試都失敗，或 JSON 解析失敗時回傳最後一次的錯誤。
pub async fn visit_with_retry(delays: &[Duration]) -> Result<Vec<Public>> {
    let now = TaipeiDateTime::now();
    let date = now + 5.days();
    let url = format!(
        "https://www.{host}/rwd/zh/announcement/publicForm?date={year}&response=json&_={time}",
        host = twse::HOST,
        year = date.year(),
        time = now.timestamp().as_millisecond()
    );
    let res = fetch_with_retry(&url, delays).await?;
    let mut result: Vec<Public> = Vec::with_capacity(2048);
    let stat = match res.stat {
        None => {
            let to_bot_msg = "Public\\.res\\.Stat is None";
            alert::notify_system_text(alert::Topic::SystemCritical, to_bot_msg).await;
            return Ok(result);
        }
        Some(stat) => stat.to_uppercase(),
    };

    if stat != "OK" {
        let to_bot_msg = "Public\\.res\\.Stat is not ok";
        alert::notify_system_text(alert::Topic::SystemCritical, to_bot_msg).await;
        return Ok(result);
    }

    result.extend(map_public_items(res.data));

    Ok(result)
}

/// 取得 `publicForm` 回應；失敗時依 `delays` 逐一等待後重抓，`delays` 用完仍失敗才回傳錯誤。
///
/// 等待時間由參數傳入，測試可傳零秒間隔，不必真的等待。
///
/// # Errors
///
/// 第一次請求與所有重試都失敗時，回傳最後一次的錯誤。
async fn fetch_with_retry(url: &str, delays: &[Duration]) -> Result<PublicFormResponse> {
    let mut pending_delays = delays.iter();
    loop {
        let why = match util::http::get_json::<PublicFormResponse>(url).await {
            Ok(res) => return Ok(res),
            Err(why) => why,
        };
        let Some(&delay) = pending_delays.next() else {
            return Err(why);
        };
        let delay_secs = delay.as_secs();
        tracing::warn!(error = %why, delay_secs, "公開申購公告抓取失敗，稍後重試");
        tokio::time::sleep(delay).await;
    }
}

/// 將 TWSE `publicForm` API 的原始資料列整理成 [`Public`] 清單。
///
/// 這是一個「純函式」——輸入只有已反序列化的資料列，不做任何網路 I/O，
/// 可直接用組好的資料驗證（見下方測試）。民國日期（`115/07/21`）
/// 在這裡轉成西元 `Date`；承銷價優先取「實際承銷價」，無法解析（如 `未訂出`）時改取「承銷價」，
/// 兩者都無法解析（如 `-`）時為 `None`。第 12 欄以後（主辦券商、申購股數、合格件數、中籤率）
/// 舊格式沒有時為空值。
fn map_public_items(data: Vec<Vec<String>>) -> Vec<Public> {
    let mut result: Vec<Public> = Vec::with_capacity(data.len());

    for item in data {
        // ["序號", "抽籤日期", "證券名稱", "證券代號", "發行市場",
        //  5"申購開始日", 6"申購結束日", "承銷股數", "實際承銷股數", "承銷價(元)",
        // 10 "實際承銷價(元)", 撥券日期(上市、上櫃日期)]
        //
        // 防禦：下面直接以索引取值到 item[11]，來源若某列欄位不足，
        // 直接索引會讓整個爬蟲 panic——寧可略過該列並留下紀錄。
        if item.len() < 12 {
            let field_count = item.len();
            tracing::warn!(
                "publicForm 資料列欄位不足（{} < 12），略過: {:?}",
                field_count,
                item
            );
            continue;
        }

        let mut p = Public::new(item[3].clone(), item[2].clone(), item[4].clone());
        p.drawing_date = util::datetime::parse_taiwan_date(&item[1]);
        p.offering_start_date = util::datetime::parse_taiwan_date(&item[5]);
        p.offering_end_date = util::datetime::parse_taiwan_date(&item[6]);
        p.issue_date = util::datetime::parse_taiwan_date(&item[11]);
        // 申購期間「實際承銷價」多為「未訂出」，此時改用「承銷價」，否則通知會顯示承銷價 0。
        let final_price = util::text::parse_decimal(&item[10], None).ok();
        p.offering_price_final = final_price.is_some();
        p.offering_price = final_price.or_else(|| util::text::parse_decimal(&item[9], None).ok());
        p.underwriting_shares = parse_count(&item[8]).or_else(|| parse_count(&item[7]));
        p.lead_underwriter = item
            .get(12)
            .map_or_else(String::new, |s| s.trim().to_string());
        p.subscription_shares = item.get(13).and_then(|s| parse_count(s));
        // 抽籤前合格件數與中籤率都是 0，與「真的 0」無法區分，一律視為尚未公布。
        p.qualified_applications = item
            .get(15)
            .and_then(|s| parse_count(s))
            .filter(|count| *count > 0);
        p.winning_rate = item
            .get(16)
            .and_then(|s| util::text::parse_decimal(s, None).ok())
            .filter(|rate| !rate.is_zero());

        result.push(p);
    }

    result
}

/// 解析含千分位的股數、件數；`-`、空字串等無法解析時為 `None`。
fn parse_count(text: &str) -> Option<i64> {
    util::text::parse_i64(text.trim(), Some(vec![','])).ok()
}

#[cfg(test)]
mod tests;
