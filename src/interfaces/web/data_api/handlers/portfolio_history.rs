//! `/portfolio/history` handler：持股的時間加權報酬、月報酬、最大回撤與大盤比較。
//!
//! 每日市值來自 `daily_money_history_member`（收盤後計算，`member_id = 0` 為該家庭合計）；
//! 買進成本取 `stock_ownership_details`、賣出所得取 `sell_history`（排除已撤銷）；
//! 大盤取 `index` 的 TAIEX。計算規則在 [`crate::domain::portfolio::performance`]；
//! 資金加權報酬（XIRR）另加發放日在期間內的現金股利，見 [`crate::domain::portfolio::xirr`]。
//!
//! 買賣的入帳日取「交易日」與「建立日」較晚者：事後補登的交易在補登前沒有反映在
//! 每日市值裡，記在交易日會讓那幾天的報酬失真。非交易日的買賣併入下一個交易日。
//! 查全部會員時，會員中途開始記錄的那天視為投入（見 `FLOWS_SQL`）。

use axum::{
    Extension, Json,
    extract::Query,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use jiff::ToSpan;
use jiff::civil::Date;
use jiff_sqlx::ToSqlx;
use rust_decimal::Decimal;

use rust_decimal::prelude::ToPrimitive;

use super::{database_error, error_response, repository_error, round2};
use crate::domain::portfolio::performance::{self, IndexClose, ValuePoint};
use crate::domain::portfolio::view::HoldingView;
use crate::domain::portfolio::xirr;
use crate::infra::database;
use crate::infra::database::repository::holding_view;
use crate::interfaces::web::data_api::dto::{
    ErrorBody, PortfolioHistoryParams, PortfolioHistoryResponse,
};

/// 期間內每日市值，依日期由舊到新；`$1` 家庭、`$2` 會員（0 為該家庭合計）。
const VALUES_SQL: &str = r#"
SELECT date, market_value
FROM daily_money_history_member
WHERE household_id = $1 AND member_id = $2
  AND date >= (SELECT max(date) FROM daily_money_history_member WHERE household_id = $1 AND member_id = $2)
      - make_interval(months => $3)
ORDER BY date
"#;

/// `$2` 之後、`$3`（含）以前的買賣，依入帳日彙總；`$1` 為範圍內的會員編號，`$4` 為是否查家庭全體。
///
/// 每位會員的買賣只計「該會員市值歷史第一天之後」的部分——更早的部位已包含在他第一天的
/// 市值裡。查全部會員時，另把每位會員市值歷史的第一天當成一筆投入（金額＝當天市值）：
/// 會員中途開始記錄時，合計市值會憑空多出他的持股，不當成投入就會被算成報酬
/// （2026-04-02 會員 3 開始記錄，合計當天多出 24.3 萬）。
const FLOWS_SQL: &str = r#"
WITH starts AS (
    SELECT member_id, min(date) AS first_date
    FROM daily_money_history_member
    WHERE member_id > 0 AND member_id = ANY($1)
    GROUP BY member_id
), flows AS (
    SELECT member_id, false AS joined,
        GREATEST(date, (created_time AT TIME ZONE 'Asia/Taipei')::date) AS booked,
        -holding_cost AS buys, 0::numeric AS sells
    FROM stock_ownership_details
    WHERE member_id = ANY($1)
    UNION ALL
    SELECT member_id, false,
        GREATEST(date, (create_time AT TIME ZONE 'Asia/Taipei')::date),
        0::numeric, amount
    FROM sell_history
    WHERE NOT is_reverted AND member_id = ANY($1)
    UNION ALL
    SELECT h.member_id, true, h.date, h.market_value, 0::numeric
    FROM daily_money_history_member h
    JOIN starts s ON s.member_id = h.member_id AND s.first_date = h.date
    WHERE $4::bool
)
SELECT f.booked AS date, SUM(f.buys) AS buys, SUM(f.sells) AS sells
FROM flows f
JOIN starts s ON s.member_id = f.member_id
WHERE (f.joined OR f.booked > s.first_date)
  AND f.booked > $2 AND f.booked <= $3
GROUP BY f.booked
ORDER BY f.booked
"#;

/// 發放日在 `$2` 之後、`$3`（含）以前的現金股利，依發放日彙總；`$1` 為範圍內的會員編號。
/// 和買賣一樣只計會員市值歷史第一天之後的部分。
const DIVIDENDS_SQL: &str = r#"
WITH starts AS (
    SELECT member_id, min(date) AS first_date
    FROM daily_money_history_member
    WHERE member_id > 0 AND member_id = ANY($1)
    GROUP BY member_id
)
SELECT d.payable_date1::date AS date, SUM(m.cash) AS cash
FROM dividend_record_detail_more m
JOIN stock_ownership_details o ON o.serial = m.stock_ownership_details_serial
JOIN starts s ON s.member_id = o.member_id
JOIN dividend d ON d.serial = m.dividend_serial
WHERE o.member_id = ANY($1) AND m.cash > 0
  AND d.payable_date1 ~ '^\d{4}-\d{2}-\d{2}$'
  AND d.payable_date1 > $2::text AND d.payable_date1 <= $3::text
  AND d.payable_date1::date > s.first_date
GROUP BY 1
ORDER BY 1
"#;

/// 期間內（往前多抓幾天以找到基準日當天或之前的收盤）的加權指數。
const INDEX_SQL: &str = r#"
SELECT date, index AS close
FROM index
WHERE category = 'TAIEX' AND date >= $1 AND date <= $2 AND index > 0
ORDER BY date
"#;

/// 往基準日前多抓的指數天數，涵蓋長假。
const INDEX_LOOKBACK_DAYS: i64 = 15;

#[derive(sqlx::FromRow)]
struct ValueRow {
    #[sqlx(try_from = "jiff_sqlx::Date")]
    date: Date,
    market_value: Decimal,
}

#[derive(sqlx::FromRow)]
struct FlowRow {
    #[sqlx(try_from = "jiff_sqlx::Date")]
    date: Date,
    buys: Decimal,
    sells: Decimal,
}

#[derive(sqlx::FromRow)]
struct DividendRow {
    #[sqlx(try_from = "jiff_sqlx::Date")]
    date: Date,
    cash: Decimal,
}

#[derive(sqlx::FromRow)]
struct IndexRow {
    #[sqlx(try_from = "jiff_sqlx::Date")]
    date: Date,
    close: Decimal,
}

/// 查詢持股在近幾個月的時間加權報酬、月報酬、最大回撤與同期大盤報酬。
///
/// 報酬只看股價、不含現金股利；買進與賣出的金額已從報酬中扣除。
///
/// # Errors
///
/// `member_id` 為負數或 `months` 不在 1–120 回 422、驗證失敗回 401；資料庫查詢失敗時
/// 記錄內部錯誤並回不含 SQL 細節的 500。市值歷史不足兩個交易日時回 200 與 `null` 欄位。
#[utoipa::path(get, path = "/api/v1/portfolio/history", tag = "data-api", params(PortfolioHistoryParams), responses((status = 200, body = PortfolioHistoryResponse), (status = 401, body = ErrorBody), (status = 422, body = ErrorBody), (status = 500, body = ErrorBody)), security(("bearer_auth" = [])))]
pub(crate) async fn portfolio_history(
    Extension(view): Extension<HoldingView>,
    Query(params): Query<PortfolioHistoryParams>,
) -> Response {
    // 範圍由 scope middleware 驗證後放進 extension（家庭全體或單一成員，7.6 N2）。
    let member_id = view.member_id_or_total();
    let members = match holding_view::member_ids(&view).await {
        Ok(members) => members,
        Err(error) => return repository_error(error),
    };
    let months = params.months.unwrap_or(12);
    if !(1..=120).contains(&months) {
        return error_response(StatusCode::UNPROCESSABLE_ENTITY, "months 必須介於 1 至 120");
    }
    let pool = database::get_connection();

    let values: Vec<ValueRow> = match sqlx::query_as(VALUES_SQL)
        .bind(view.household_id())
        .bind(member_id)
        .bind(i32::from(months))
        .fetch_all(pool)
        .await
    {
        Ok(rows) => rows,
        Err(error) => return database_error(error),
    };
    let (Some(first), Some(last)) = (values.first(), values.last()) else {
        return Json(PortfolioHistoryResponse::new(member_id, None)).into_response();
    };
    let (from, to) = (first.date, last.date);

    let flows: Vec<FlowRow> = match sqlx::query_as(FLOWS_SQL)
        .bind(&members)
        .bind(from.to_sqlx())
        .bind(to.to_sqlx())
        .bind(view.member_id().is_none())
        .fetch_all(pool)
        .await
    {
        Ok(rows) => rows,
        Err(error) => return database_error(error),
    };
    let index: Vec<IndexRow> = match sqlx::query_as(INDEX_SQL)
        .bind((from - INDEX_LOOKBACK_DAYS.days()).to_sqlx())
        .bind(to.to_sqlx())
        .fetch_all(pool)
        .await
    {
        Ok(rows) => rows,
        Err(error) => return database_error(error),
    };

    let dividends: Vec<DividendRow> = match sqlx::query_as(DIVIDENDS_SQL)
        .bind(&members)
        .bind(from.to_string())
        .bind(to.to_string())
        .fetch_all(pool)
        .await
    {
        Ok(rows) => rows,
        Err(error) => return database_error(error),
    };

    let points = attach_flows(values, flows);
    let dividends: Vec<(Date, f64)> = dividends
        .into_iter()
        .map(|row| (row.date, to_f64(row.cash)))
        .collect();
    let money_weighted = money_weighted(&points, &dividends);
    let index: Vec<IndexClose> = index
        .into_iter()
        .map(|row| IndexClose {
            date: row.date,
            close: row.close,
        })
        .collect();
    let mut response =
        PortfolioHistoryResponse::new(member_id, performance::evaluate(&points, &index));
    if response.from.is_some() {
        response.dividends = Some(round2(dividends.iter().map(|(_, cash)| cash).sum()));
        response.money_weighted_return_percent = money_weighted.map(|(period, _)| period);
        response.money_weighted_annualized_percent = money_weighted.and_then(|(_, annual)| annual);
    }
    Json(response).into_response()
}

/// 資金加權報酬：回傳（期間報酬 %，年化報酬 %；未滿一年為 `None`）；無解時回 `None`。
///
/// 第一天的市值為投入（第一天的買賣已含在市值裡），之後每天的買進為投入、賣出為取回，
/// 股利在發放日取回，最後一天的市值為取回。
fn money_weighted(points: &[ValuePoint], dividends: &[(Date, f64)]) -> Option<(f64, Option<f64>)> {
    let (first, last) = (points.first()?, points.last()?);
    if first.date >= last.date {
        return None;
    }
    let mut flows: Vec<(Date, f64)> = vec![(first.date, -to_f64(first.market_value))];
    for point in &points[1..] {
        let net = to_f64(point.sells) - to_f64(point.buys);
        if net != 0.0 {
            flows.push((point.date, net));
        }
    }
    flows.extend_from_slice(dividends);
    flows.push((last.date, to_f64(last.market_value)));
    let annual = xirr::xirr(&flows)?;
    let days = (last.date - first.date).get_days();
    let period = round2(xirr::period_return(annual, days) * 100.0);
    Some((period, (days >= 365).then(|| round2(annual * 100.0))))
}

fn to_f64(value: Decimal) -> f64 {
    value.to_f64().unwrap_or(0.0)
}

/// 把每筆買賣併入入帳日當天或之後的第一個交易日；晚於最後一個交易日的不計。
fn attach_flows(values: Vec<ValueRow>, flows: Vec<FlowRow>) -> Vec<ValuePoint> {
    let mut points: Vec<ValuePoint> = values
        .into_iter()
        .map(|row| ValuePoint {
            date: row.date,
            market_value: row.market_value,
            buys: Decimal::ZERO,
            sells: Decimal::ZERO,
        })
        .collect();
    for flow in flows {
        let position = points.partition_point(|point| point.date < flow.date);
        if let Some(point) = points.get_mut(position) {
            point.buys += flow.buys;
            point.sells += flow.sells;
        }
    }
    points
}

#[cfg(test)]
mod tests;
