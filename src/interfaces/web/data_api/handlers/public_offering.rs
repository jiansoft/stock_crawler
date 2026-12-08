//! `/market/public-offerings` handler：股票公開申購清單（申購狀態、參考市價、溢價差、扣款與還款日）。

use axum::{
    Json,
    extract::Query,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use jiff::civil::Date;
use rust_decimal::Decimal;

use super::{decimal_to_f64, error_response};
use crate::app::calculation::public_offering::{self, PublicOffering};
use crate::core::util::datetime::today;
use crate::interfaces::web::data_api::dto::{
    ErrorBody, PublicOfferingItem, PublicOfferingsParams, PublicOfferingsResponse,
};

/// `recent_days` 未提供時的預設值。
const DEFAULT_RECENT_DAYS: i32 = 14;

/// 查詢股票公開申購清單。
///
/// 列出申購期間未到、申購中、待抽籤，以及抽籤日在最近 `recent_days` 天內的項目（不含公債）。
/// 外部來源（證交所公告、櫃買興櫃行情、休市日表）快取 5 分鐘。
///
/// # Errors
///
/// `recent_days` 超出 0–90 回 422；驗證失敗回 401；證交所公告讀不到回 503。
#[utoipa::path(get, path = "/api/v1/market/public-offerings", tag = "data-api", params(PublicOfferingsParams), responses((status = 200, body = PublicOfferingsResponse), (status = 401, body = ErrorBody), (status = 422, body = ErrorBody), (status = 503, body = ErrorBody)), security(("bearer_auth" = [])))]
pub(crate) async fn public_offerings(Query(params): Query<PublicOfferingsParams>) -> Response {
    let recent_days = params.recent_days.unwrap_or(DEFAULT_RECENT_DAYS);
    if !(0..=90).contains(&recent_days) {
        return error_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            "recent_days 必須介於 0 至 90",
        );
    }
    let today = today();
    match public_offering::load(today, recent_days).await {
        Ok(offerings) => Json(to_response(today, offerings)).into_response(),
        Err(why) => {
            tracing::warn!("公開申購清單讀取失敗: {why:#}");
            error_response(StatusCode::SERVICE_UNAVAILABLE, "公開申購公告暫時無法取得")
        }
    }
}

/// 組出回應。
fn to_response(today: Date, offerings: Vec<PublicOffering>) -> PublicOfferingsResponse {
    PublicOfferingsResponse {
        data_as_of: today.to_string(),
        offerings: offerings.into_iter().map(to_item).collect(),
    }
}

/// 一檔申購轉成 API DTO。
fn to_item(offering: PublicOffering) -> PublicOfferingItem {
    let PublicOffering {
        public,
        status,
        reference_price,
        premium,
        payment_date,
        refund_date,
    } = offering;
    let expected_profit = premium
        .zip(public.subscription_shares)
        .map(|(value, shares)| value.gap * Decimal::from(shares));
    PublicOfferingItem {
        status: status.code().to_string(),
        status_label: status.label().to_string(),
        offering_price: decimal_to_f64(public.offering_price),
        offering_price_final: public.offering_price_final,
        reference_price: decimal_to_f64(reference_price),
        premium: decimal_to_f64(premium.map(|value| value.gap)),
        premium_percent: decimal_to_f64(premium.map(|value| value.percent)),
        expected_profit: decimal_to_f64(expected_profit),
        subscription_shares: public.subscription_shares,
        underwriting_shares: public.underwriting_shares,
        offering_start_date: date_text(public.offering_start_date),
        offering_end_date: date_text(public.offering_end_date),
        payment_date: date_text(payment_date),
        drawing_date: date_text(public.drawing_date),
        refund_date: date_text(refund_date),
        issue_date: date_text(public.issue_date),
        qualified_applications: public.qualified_applications,
        winning_rate: decimal_to_f64(public.winning_rate),
        stock_symbol: public.stock_symbol,
        name: public.stock_name,
        market: public.market,
        lead_underwriter: public.lead_underwriter,
    }
}

/// 日期轉 `YYYY-MM-DD`。
fn date_text(date: Option<Date>) -> Option<String> {
    date.map(|value| value.to_string())
}

#[cfg(test)]
mod tests;
