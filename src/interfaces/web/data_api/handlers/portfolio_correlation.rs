//! `/portfolio/correlation` handler：目前持股（含 ETF）近 N 個交易日報酬的相關係數、
//! 年化波動度與各持股的風險貢獻。
//!
//! 每日報酬取 `"DailyQuotes"."ChangeRange"`（以參考價計算，除權息日已扣除股利），
//! 權重為目前市值；計算規則在 [`crate::domain::portfolio::correlation`]。

use std::collections::BTreeMap;

use axum::{
    Extension, Json,
    extract::Query,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use jiff::civil::Date;
use sqlx::PgPool;

use super::{database_error, error_response, repository_error, round2, round4};
use crate::domain::portfolio::correlation::{self, CorrelationPair, HoldingReturns, PortfolioRisk};
use crate::domain::portfolio::view::HoldingView;
use crate::infra::database;
use crate::infra::database::repository::holding_view;
use crate::interfaces::web::data_api::dto::{
    CorrelationPairItem, ErrorBody, PortfolioCorrelationHolding, PortfolioCorrelationParams,
    PortfolioCorrelationResponse,
};

/// 最多分析幾檔（依市值由大到小）。
const MAX_HOLDINGS: i64 = 40;
/// 回應列出的高相關組合數。
const HIGH_PAIRS: usize = 10;
/// 回應列出的低相關組合數。
const LOW_PAIRS: usize = 5;

/// 目前持股（未售出、依代號合併）的代號、名稱與市值；`$1` 為範圍內的會員。
const HOLDINGS_SQL: &str = r#"
SELECT o.security_code AS stock_symbol, COALESCE(s."Name", '') AS name,
    (SUM(o.share_quantity) * ldq.closing_price)::float8 AS market_value
FROM stock_ownership_details o
JOIN last_daily_quotes ldq ON ldq.stock_symbol = o.security_code
LEFT JOIN stocks s ON s.stock_symbol = o.security_code
WHERE NOT o.is_sold AND o.member_id = ANY($1)
GROUP BY o.security_code, s."Name", ldq.closing_price
HAVING SUM(o.share_quantity) > 0 AND ldq.closing_price > 0
ORDER BY market_value DESC, o.security_code
LIMIT $2
"#;

/// 持股最近 `$2` 個交易日（有任一持股成交的日子）的每日報酬；只在最新日線往前 `$3` 個日曆日內找。
const RETURNS_SQL: &str = r#"
WITH days AS (
    SELECT DISTINCT "Date"
    FROM "DailyQuotes"
    WHERE stock_symbol = ANY($1) AND "ClosingPrice" > 0
      AND "Date" >= (SELECT max("Date") FROM "DailyQuotes" WHERE stock_symbol = ANY($1)) - $3::int
    ORDER BY "Date" DESC
    LIMIT $2
)
SELECT stock_symbol, "Date" AS date, ("ChangeRange" / 100)::float8 AS change
FROM "DailyQuotes"
WHERE stock_symbol = ANY($1) AND "ClosingPrice" > 0
  AND "Date" >= (SELECT min("Date") FROM days)
"#;

#[derive(sqlx::FromRow)]
struct HoldingRow {
    stock_symbol: String,
    name: String,
    market_value: f64,
}

#[derive(sqlx::FromRow)]
struct ReturnRow {
    stock_symbol: String,
    #[sqlx(try_from = "jiff_sqlx::Date")]
    date: Date,
    change: f64,
}

/// 查詢持股報酬的相關係數、年化波動度與風險貢獻。
///
/// # Errors
///
/// `days` 不在 40–500 或 `member_id` 為負數回 422、驗證失敗回 401；資料庫查詢失敗回不含 SQL
/// 細節的 500。持股或共同交易日不足時回 200，統計欄位為 `null`。
#[utoipa::path(get, path = "/api/v1/portfolio/correlation", tag = "data-api", params(PortfolioCorrelationParams), responses((status = 200, body = PortfolioCorrelationResponse), (status = 401, body = ErrorBody), (status = 422, body = ErrorBody), (status = 500, body = ErrorBody)), security(("bearer_auth" = [])))]
pub(crate) async fn portfolio_correlation(
    Extension(view): Extension<HoldingView>,
    Query(params): Query<PortfolioCorrelationParams>,
) -> Response {
    let days = params.days.unwrap_or(120);
    if !(40..=500).contains(&days) {
        return error_response(StatusCode::UNPROCESSABLE_ENTITY, "days 必須介於 40 至 500");
    }
    let members = match holding_view::member_ids(&view).await {
        Ok(members) => members,
        Err(error) => return repository_error(error),
    };
    let holdings = match load(database::get_connection(), &members, days).await {
        Ok(holdings) => holdings,
        Err(error) => return database_error(error),
    };
    Json(response(
        view.member_id_or_total(),
        days,
        correlation::evaluate(holdings),
    ))
    .into_response()
}

/// 讀出持股與各自的每日報酬。
async fn load(pool: &PgPool, members: &[i64], days: u16) -> sqlx::Result<Vec<HoldingReturns>> {
    let rows: Vec<HoldingRow> = sqlx::query_as(HOLDINGS_SQL)
        .bind(members)
        .bind(MAX_HOLDINGS)
        .fetch_all(pool)
        .await?;
    let symbols: Vec<&str> = rows.iter().map(|row| row.stock_symbol.as_str()).collect();
    // 交易日約占日曆日的 68%，往前多抓一倍再加長假的餘裕。
    let calendar_days = i32::from(days) * 2 + 30;
    let returns: Vec<ReturnRow> = sqlx::query_as(RETURNS_SQL)
        .bind(&symbols)
        .bind(i64::from(days))
        .bind(calendar_days)
        .fetch_all(pool)
        .await?;
    let mut by_symbol: BTreeMap<String, BTreeMap<Date, f64>> = BTreeMap::new();
    for row in returns {
        by_symbol
            .entry(row.stock_symbol)
            .or_default()
            .insert(row.date, row.change);
    }
    Ok(rows
        .into_iter()
        .map(|row| HoldingReturns {
            returns: by_symbol.remove(&row.stock_symbol).unwrap_or_default(),
            symbol: row.stock_symbol,
            name: row.name,
            market_value: row.market_value,
        })
        .collect())
}

/// 組出回應；`risk` 為 `None` 時統計欄位為 `null`。
fn response(
    member_id: i64,
    days: u16,
    risk: Option<PortfolioRisk>,
) -> PortfolioCorrelationResponse {
    let Some(risk) = risk else {
        return PortfolioCorrelationResponse {
            member_id,
            days,
            from: None,
            to: None,
            observations: 0,
            volatility_percent: None,
            weighted_volatility_percent: None,
            diversification_ratio: None,
            average_correlation: None,
            holdings: Vec::new(),
            high_pairs: Vec::new(),
            low_pairs: Vec::new(),
            excluded: Vec::new(),
        };
    };
    let pair = |pair: &CorrelationPair| CorrelationPairItem {
        first: pair.first.clone(),
        second: pair.second.clone(),
        correlation: round4(pair.correlation),
    };
    let high_pairs = risk.pairs.iter().take(HIGH_PAIRS).map(pair).collect();
    let low_pairs = risk.pairs.iter().rev().take(LOW_PAIRS).map(pair).collect();
    PortfolioCorrelationResponse {
        member_id,
        days,
        from: Some(risk.from.to_string()),
        to: Some(risk.to.to_string()),
        observations: risk.observations,
        volatility_percent: Some(round2(risk.volatility * 100.0)),
        weighted_volatility_percent: Some(round2(risk.weighted_volatility * 100.0)),
        diversification_ratio: (risk.volatility > 0.0)
            .then(|| round2(risk.weighted_volatility / risk.volatility)),
        average_correlation: risk.average_correlation.map(round4),
        holdings: risk
            .holdings
            .iter()
            .map(|holding| PortfolioCorrelationHolding {
                stock_symbol: holding.symbol.clone(),
                name: holding.name.clone(),
                weight_percent: round2(holding.weight * 100.0),
                volatility_percent: round2(holding.volatility * 100.0),
                average_correlation: holding.average_correlation.map(round4),
                risk_contribution_percent: round2(holding.risk_contribution * 100.0),
            })
            .collect(),
        high_pairs,
        low_pairs,
        excluded: risk.excluded,
    }
}
