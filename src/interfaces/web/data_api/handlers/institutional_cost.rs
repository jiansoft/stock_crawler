//! `/stocks/{symbol}/institutional-cost` handler：外資、投信、自營商與合計在最近 20／60／120／240
//! 個交易日的淨買賣超，以及買超日、賣超日的成交均價。
//!
//! 籌碼取 `chip_daily`，成交均價為當日成交金額 ÷ 成交股數；計算規則在
//! [`crate::domain::quote::institutional_cost`]。

use axum::{
    Json,
    extract::{Path, Query},
    response::{IntoResponse, Response},
};
use jiff::civil::Date;

use super::{database_error, ensure_stock_exists, round2};
use crate::domain::quote::institutional_cost::{self, FlowDay};
use crate::infra::database;
use crate::interfaces::web::data_api::dto::{
    ErrorBody, InstitutionalCostItem, InstitutionalCostParams, InstitutionalCostResponse,
};

/// 法人名稱與取出該類法人淨買賣超的函式。
type Investor = (&'static str, fn(&FlowRow) -> i64);

/// 統計的區間（交易日數）。
const WINDOWS: [usize; 4] = [20, 60, 120, 240];

/// 最近 240 個有籌碼資料的交易日，由新到舊。
const FLOWS_SQL: &str = r#"
SELECT c.date, c.foreign_net, c.trust_net, c.dealer_net,
    (q."TradeValue" / NULLIF(q."TradingVolume", 0))::float8 AS average_price
FROM chip_daily c
LEFT JOIN "DailyQuotes" q ON q.stock_symbol = c.stock_symbol AND q."Date" = c.date
WHERE c.stock_symbol = $1
ORDER BY c.date DESC
LIMIT 240
"#;

#[derive(sqlx::FromRow)]
struct FlowRow {
    #[sqlx(try_from = "jiff_sqlx::Date")]
    date: Date,
    foreign_net: Option<i64>,
    trust_net: Option<i64>,
    dealer_net: Option<i64>,
    average_price: Option<f64>,
}

/// 查詢法人買超均價。
///
/// # Errors
///
/// 股票不存在回 404、驗證失敗回 401；資料庫查詢失敗回不含 SQL 細節的 500。沒有籌碼資料時回 200、
/// `items` 為空陣列。
#[utoipa::path(get, path = "/api/v1/stocks/{symbol}/institutional-cost", tag = "data-api", params(("symbol" = String, Path, description = "股票代號"), InstitutionalCostParams), responses((status = 200, body = InstitutionalCostResponse), (status = 401, body = ErrorBody), (status = 404, body = ErrorBody), (status = 500, body = ErrorBody)), security(("bearer_auth" = [])))]
pub(crate) async fn institutional_cost(
    Path(symbol): Path<String>,
    Query(_params): Query<InstitutionalCostParams>,
) -> Response {
    if let Some(response) = ensure_stock_exists(&symbol).await {
        return response;
    }
    let pool = database::get_connection();
    let rows: Vec<FlowRow> = match sqlx::query_as(FLOWS_SQL)
        .bind(&symbol)
        .fetch_all(pool)
        .await
    {
        Ok(rows) => rows,
        Err(error) => return database_error(error),
    };
    let closing_price: Option<f64> = match sqlx::query_scalar(
        "SELECT closing_price::float8 FROM last_daily_quotes WHERE stock_symbol = $1 AND closing_price > 0",
    )
    .bind(&symbol)
    .fetch_optional(pool)
    .await
    {
        Ok(price) => price,
        Err(error) => return database_error(error),
    };
    Json(response(symbol, closing_price, &rows)).into_response()
}

/// 組出回應：四類法人各四個區間。
fn response(
    stock_symbol: String,
    closing_price: Option<f64>,
    rows: &[FlowRow],
) -> InstitutionalCostResponse {
    let investors: [Investor; 4] = [
        ("foreign", |row| row.foreign_net.unwrap_or(0)),
        ("trust", |row| row.trust_net.unwrap_or(0)),
        ("dealer", |row| row.dealer_net.unwrap_or(0)),
        ("total", |row| {
            row.foreign_net.unwrap_or(0) + row.trust_net.unwrap_or(0) + row.dealer_net.unwrap_or(0)
        }),
    ];
    let mut items = Vec::new();
    if !rows.is_empty() {
        for (investor, net) in investors {
            let days: Vec<FlowDay> = rows
                .iter()
                .map(|row| FlowDay {
                    net_shares: net(row),
                    average_price: row.average_price.filter(|price| *price > 0.0),
                })
                .collect();
            for window in WINDOWS {
                let cost = institutional_cost::cost(&days, window);
                items.push(InstitutionalCostItem {
                    investor: investor.to_owned(),
                    window,
                    days: cost.days,
                    net_lots: lots(cost.net_shares),
                    buy_days: cost.buy_days,
                    sell_days: cost.sell_days,
                    buy_lots: lots(cost.buy_shares),
                    buy_price: cost.buy_price.map(round2),
                    sell_lots: lots(cost.sell_shares),
                    sell_price: cost.sell_price.map(round2),
                    close_vs_buy_percent: closing_price
                        .zip(cost.buy_price)
                        .map(|(close, buy)| round2((close / buy - 1.0) * 100.0)),
                });
            }
        }
    }
    InstitutionalCostResponse {
        stock_symbol,
        date: rows.first().map(|row| row.date.to_string()),
        closing_price,
        items,
    }
}

/// 股換算成張（四捨五入）。
fn lots(shares: i64) -> i64 {
    (shares as f64 / 1000.0).round() as i64
}

#[cfg(test)]
mod tests;
