//! TWSE 發行量加權股價報酬指數（`MFI94U`）：把成分股現金股利再投入的加權指數。
//!
//! - 一次回傳一個月（`date=YYYYMM01`），2003-01-02 起有資料（起點 4,524.92，與當天加權指數相同）。
//! - `data` 每列是 `[民國日期, 指數]`，日期在 2011 年前是 ` 92/01/02` 這種前面補空白的格式，
//!   數值帶千分位逗號。
//! - 查無資料（未來月份、2003 年以前）時 `stat` 不是 `OK`、沒有 `data`。

use anyhow::Result;
use jiff::civil::Date;
use rust_decimal::Decimal;
use serde::Deserialize;

use crate::core::util;
use crate::infra::crawler::twse;

/// `MFI94U` 的回應。
#[derive(Debug, Default, Clone, PartialEq, Deserialize)]
pub struct TotalReturnIndexDto {
    /// API 回應狀態，`OK` 才有資料。
    pub stat: String,
    /// 原始資料列：`[民國日期, 指數]`。
    pub data: Option<Vec<Vec<String>>>,
}

impl TotalReturnIndexDto {
    /// 解析出 `(日期, 報酬指數)`，依回應順序（由舊到新）；格式不符的列略過。
    pub fn points(&self) -> Vec<(Date, Decimal)> {
        if !self.stat.eq_ignore_ascii_case("OK") {
            return Vec::new();
        }
        let Some(rows) = &self.data else {
            return Vec::new();
        };
        let mut points = Vec::with_capacity(rows.len());
        for row in rows {
            if let [date, value, ..] = row.as_slice()
                && let (Some(date), Ok(value)) =
                    (parse_roc_date(date), util::text::parse_decimal(value, None))
                && value > Decimal::ZERO
            {
                points.push((date, value));
            }
        }
        points
    }
}

/// 取得 `month` 所在月份的報酬指數（只看年月）。
///
/// # Errors
///
/// 請求失敗或回應不是預期的 JSON 時回傳錯誤；查無資料不是錯誤（[`TotalReturnIndexDto::points`] 為空）。
pub async fn visit(month: Date) -> Result<TotalReturnIndexDto> {
    let url = format!(
        "https://www.{}/rwd/zh/TAIEX/MFI94U?date={}&response=json",
        twse::HOST,
        month.strftime("%Y%m01")
    );
    util::http::get_json::<TotalReturnIndexDto>(&url).await
}

/// 民國日期 `115/12/01`（可能前面補空白）轉西元日期。
fn parse_roc_date(text: &str) -> Option<Date> {
    let mut parts = text.trim().split('/');
    let year: i16 = parts.next()?.trim().parse().ok()?;
    let month: i8 = parts.next()?.parse().ok()?;
    let day: i8 = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Date::new(year.checked_add(1911)?, month, day).ok()
}

#[cfg(test)]
mod tests;
