//! `/market/seasonality` handler：加權指數或個股最近幾個完整年度的月份季節性。
//!
//! 加權指數用 `index` 表每月最後一個交易日的收盤（不含息）；個股用 `"DailyQuotes"."ChangeRange"`
//! 逐日複利（以參考價計算，除權息日已扣除股利，相當於含息報酬）。本月尚未結束，不納入。
//! 統計規則在 [`crate::domain::market_index::seasonality`]。

use axum::{
    Json,
    extract::Query,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use jiff::ToSpan;
use jiff::civil::Date;
use jiff_sqlx::ToSqlx;

use super::{database_error, ensure_stock_exists, error_response, round2};
use crate::core::util::datetime::today;
use crate::domain::market_index::seasonality::{self, MonthReturn};
use crate::infra::database;
use crate::interfaces::web::data_api::dto::{
    ErrorBody, SeasonalityMonth, SeasonalityParams, SeasonalityResponse, SeasonalityYearValue,
};

/// 代表加權指數的代號。
const INDEX_SYMBOL: &str = "TAIEX";

/// 加權指數每月最後一個交易日的收盤，與前一個月比較；`$1` 起、`$2`（不含）止。
const INDEX_SQL: &str = r#"
WITH month_end AS (
    SELECT DISTINCT ON (date_trunc('month', date)) date, index::float8 AS close
    FROM index
    WHERE category = 'TAIEX' AND date >= $1::date - 40 AND date < $2 AND index > 0
    ORDER BY date_trunc('month', date), date DESC
), changes AS (
    SELECT date, (close / LAG(close) OVER (ORDER BY date) - 1) * 100 AS percent
    FROM month_end
)
SELECT EXTRACT(YEAR FROM date)::int2 AS year, EXTRACT(MONTH FROM date)::int2 AS month, percent
FROM changes
WHERE date >= $1 AND percent IS NOT NULL
ORDER BY date
"#;

/// 個股逐月複利報酬；`$2` 起、`$3`（不含）止。`partial` 標出上市當月（第一筆不在期間第一個月）。
const STOCK_SQL: &str = r#"
WITH months AS (
    SELECT EXTRACT(YEAR FROM "Date")::int2 AS year, EXTRACT(MONTH FROM "Date")::int2 AS month,
        ((exp(sum(ln(1 + "ChangeRange" / 100))) - 1) * 100)::float8 AS percent
    FROM "DailyQuotes"
    WHERE stock_symbol = $1 AND "Date" >= $2 AND "Date" < $3
      AND "ClosingPrice" > 0 AND "ChangeRange" > -100
    GROUP BY 1, 2
)
SELECT year, month, percent
FROM months
ORDER BY year, month
"#;

#[derive(sqlx::FromRow)]
struct MonthRow {
    year: i16,
    month: i16,
    percent: f64,
}

/// 查詢月份季節性。
///
/// # Errors
///
/// `years` 不在 1–30 回 422、股票不存在回 404、驗證失敗回 401；資料庫查詢失敗回不含 SQL 細節的 500。
#[utoipa::path(get, path = "/api/v1/market/seasonality", tag = "data-api", params(SeasonalityParams), responses((status = 200, body = SeasonalityResponse), (status = 401, body = ErrorBody), (status = 404, body = ErrorBody), (status = 422, body = ErrorBody), (status = 500, body = ErrorBody)), security(("bearer_auth" = [])))]
pub(crate) async fn seasonality(Query(params): Query<SeasonalityParams>) -> Response {
    let years = params.years.unwrap_or(10);
    if !(1..=30).contains(&years) {
        return error_response(StatusCode::UNPROCESSABLE_ENTITY, "years 必須介於 1 至 30");
    }
    let symbol = params
        .symbol
        .map(|symbol| symbol.trim().to_uppercase())
        .filter(|symbol| !symbol.is_empty() && symbol != INDEX_SYMBOL);
    let today = today();
    let until = today.first_of_month();
    let since = until - i64::from(years).years();
    let pool = database::get_connection();
    let (target, name, basis, rows) = match &symbol {
        None => {
            let rows = sqlx::query_as::<_, MonthRow>(INDEX_SQL)
                .bind(since.to_sqlx())
                .bind(until.to_sqlx())
                .fetch_all(pool)
                .await;
            (
                INDEX_SYMBOL.to_owned(),
                "加權指數".to_owned(),
                "price",
                rows,
            )
        }
        Some(symbol) => {
            if let Some(response) = ensure_stock_exists(symbol).await {
                return response;
            }
            let name: String = sqlx::query_scalar(
                r#"SELECT COALESCE("Name", '') FROM stocks WHERE stock_symbol = $1"#,
            )
            .bind(symbol)
            .fetch_one(pool)
            .await
            .unwrap_or_default();
            let rows = sqlx::query_as::<_, MonthRow>(STOCK_SQL)
                .bind(symbol)
                .bind(since.to_sqlx())
                .bind(until.to_sqlx())
                .fetch_all(pool)
                .await;
            (symbol.clone(), name, "total", rows)
        }
    };
    let rows = match rows {
        Ok(rows) => rows,
        Err(error) => return database_error(error),
    };
    Json(response(target, name, basis, years, since, today, rows)).into_response()
}

/// 組出回應。個股第一個月若不是期間的第一個月，是上市當月（不完整），不納入。
fn response(
    symbol: String,
    name: String,
    basis: &str,
    years: u8,
    since: Date,
    today: Date,
    rows: Vec<MonthRow>,
) -> SeasonalityResponse {
    let mut returns: Vec<MonthReturn> = rows
        .into_iter()
        .filter_map(|row| {
            Some(MonthReturn {
                year: row.year,
                month: i8::try_from(row.month).ok()?,
                percent: row.percent,
            })
        })
        .collect();
    if basis == "total"
        && returns
            .first()
            .is_some_and(|first| (first.year, first.month) != (since.year(), since.month()))
    {
        returns.remove(0);
    }
    let label = |value: &MonthReturn| format!("{:04}-{:02}", value.year, value.month);
    let year_value = |value: MonthReturn| SeasonalityYearValue {
        year: value.year,
        percent: round2(value.percent),
    };
    SeasonalityResponse {
        symbol,
        name,
        years,
        from: returns.first().map(label),
        to: returns.last().map(label),
        current_month: today.month(),
        basis: basis.to_owned(),
        months: seasonality::by_month(&returns)
            .into_iter()
            .map(|stats| SeasonalityMonth {
                month: stats.month,
                years: stats.years,
                average_percent: round2(stats.average),
                median_percent: round2(stats.median),
                positive_rate: round2(stats.positive_rate),
                best: year_value(stats.best),
                worst: year_value(stats.worst),
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests;
