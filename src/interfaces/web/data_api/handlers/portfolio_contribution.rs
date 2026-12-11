//! `/portfolio/contribution` handler：期間內每檔持股的損益貢獻；計算規則在
//! [`crate::domain::portfolio::contribution`]。

use axum::{
    Extension, Json,
    extract::Query,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use jiff::ToSpan;
use jiff::civil::Date;

use super::{error_response, parse_optional_date, repository_error, round2};
use crate::core::util::datetime::today;
use crate::domain::portfolio::contribution::{
    self, ContributionSummary, PortfolioContributionQuery,
};
use crate::domain::portfolio::view::HoldingView;
use crate::infra::database::repository::portfolio::PgPortfolioRepository;
use crate::interfaces::web::data_api::dto::{
    ErrorBody, PortfolioContributionParams, PortfolioContributionResponse,
    PortfolioContributionStock,
};

/// 省略起日時往前幾天。
const DEFAULT_DAYS: i32 = 30;
/// 期間上限（日曆日）。
const MAX_DAYS: i32 = 3_660;

/// 查詢期間內每檔持股的損益貢獻（期末仍持有與期間內賣出的批次）。
///
/// # Errors
///
/// 日期格式錯誤、起日不早於迄日或期間超過 10 年回 422；`member_id` 為負數回 422、驗證失敗回 401；
/// 資料庫查詢失敗回不含 SQL 細節的 500。
#[utoipa::path(get, path = "/api/v1/portfolio/contribution", tag = "data-api", params(PortfolioContributionParams), responses((status = 200, body = PortfolioContributionResponse), (status = 401, body = ErrorBody), (status = 422, body = ErrorBody), (status = 500, body = ErrorBody)), security(("bearer_auth" = [])))]
pub(crate) async fn portfolio_contribution(
    Extension(view): Extension<HoldingView>,
    Query(params): Query<PortfolioContributionParams>,
) -> Response {
    let (from, to) = match period(params.from.as_deref(), params.to.as_deref(), today()) {
        Ok(period) => period,
        Err(message) => return error_response(StatusCode::UNPROCESSABLE_ENTITY, message),
    };
    match PgPortfolioRepository::new()
        .fetch_lot_changes(&view, from, to)
        .await
    {
        Ok(lots) => Json(response(
            view.member_id_or_total(),
            from,
            to,
            contribution::summarize(lots),
        ))
        .into_response(),
        Err(error) => repository_error(error),
    }
}

/// 解析期間：迄日省略為 `today`、起日省略為迄日往前 [`DEFAULT_DAYS`] 天。
fn period(from: Option<&str>, to: Option<&str>, today: Date) -> Result<(Date, Date), &'static str> {
    let to = parse_optional_date(to)?.unwrap_or(today);
    let from = match parse_optional_date(from)? {
        Some(from) => from,
        None => to
            .checked_sub(DEFAULT_DAYS.days())
            .map_err(|_| "to 超出可計算的日期範圍")?,
    };
    if from >= to {
        return Err("from 必須早於 to");
    }
    let days = (to - from).get_days();
    if days > MAX_DAYS {
        return Err("期間不可超過 3660 天");
    }
    Ok((from, to))
}

/// 組出回應（金額與百分比取兩位小數）。
fn response(
    member_id: i64,
    from: Date,
    to: Date,
    summary: ContributionSummary,
) -> PortfolioContributionResponse {
    let total = summary.contribution;
    let stocks = summary
        .stocks
        .into_iter()
        .map(|stock| PortfolioContributionStock {
            share_percent: (total != 0.0).then(|| round2(stock.contribution / total * 100.0)),
            stock_symbol: stock.symbol,
            name: stock.name,
            start_value: round2(stock.start_value),
            end_value: round2(stock.end_value),
            dividends: round2(stock.dividends),
            contribution: round2(stock.contribution),
            return_percent: stock.return_percent.map(round2),
            sold: stock.sold,
        })
        .collect();
    PortfolioContributionResponse {
        member_id,
        from: from.to_string(),
        to: to.to_string(),
        start_value: round2(summary.start_value),
        end_value: round2(summary.end_value),
        dividends: round2(summary.dividends),
        contribution: round2(total),
        return_percent: summary.return_percent.map(round2),
        stocks,
    }
}

#[cfg(test)]
mod tests;
