//! 興櫃股票的最新成交行情（櫃買中心 OpenAPI `tpex_esb_latest_statistics`）。
//!
//! 公開申購的股票多半已在興櫃交易，資料庫的日報價沒有興櫃股，申購頁與申購提醒的
//! 「參考市價」以這裡的最新成交價為準（與券商申購頁的參考市價一致）。

use anyhow::Result;
use rust_decimal::Decimal;
use serde::Deserialize;

use crate::{core::util, infra::crawler::tpex};

/// 櫃買中心 OpenAPI 回應中的一檔興櫃股票（只取用到的欄位）。
#[derive(Deserialize, Debug, Default)]
struct EmergingQuoteRaw {
    /// 股票代號。
    #[serde(rename = "SecuritiesCompanyCode", default)]
    code: String,
    /// 最後成交價。
    #[serde(rename = "LatestPrice", default)]
    latest_price: String,
    /// 當日加權平均價。
    #[serde(rename = "Average", default)]
    average: String,
    /// 前一營業日加權平均價。
    #[serde(rename = "PreviousAveragePrice", default)]
    previous_average_price: String,
}

/// 一檔興櫃股票的參考市價。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmergingQuote {
    /// 股票代號。
    pub stock_symbol: String,
    /// 參考市價：最後成交價，當日沒有成交時依序改用當日均價、前一日均價。
    pub price: Decimal,
}

/// 取得全部興櫃股票的最新參考市價。
///
/// # Errors
///
/// HTTP 請求或 JSON 解析失敗時回傳錯誤。
pub async fn visit() -> Result<Vec<EmergingQuote>> {
    let url = format!(
        "https://{}/openapi/v1/tpex_esb_latest_statistics",
        tpex::HOST
    );
    let data = util::http::get_json::<Vec<EmergingQuoteRaw>>(&url).await?;
    Ok(parse_items(data))
}

/// 整理成參考市價清單；三種價格都無法解析或不是正數的股票略過。
fn parse_items(data: Vec<EmergingQuoteRaw>) -> Vec<EmergingQuote> {
    let mut quotes = Vec::with_capacity(data.len());
    for item in data {
        let stock_symbol = item.code.trim();
        if stock_symbol.is_empty() {
            continue;
        }
        let candidates = [
            &item.latest_price,
            &item.average,
            &item.previous_average_price,
        ];
        let price = candidates
            .into_iter()
            .filter_map(|text| util::text::parse_decimal(text.trim(), None).ok())
            .find(|price| price.is_sign_positive() && !price.is_zero());
        if let Some(price) = price {
            quotes.push(EmergingQuote {
                stock_symbol: stock_symbol.to_string(),
                price,
            });
        }
    }
    quotes
}

#[cfg(test)]
mod tests;
