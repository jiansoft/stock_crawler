//! 配股除權後、新股本還沒反映在每股淨值之前的稀釋倍數。
//!
//! 每股淨值取自最近一期季報，季底若在除權日之前（或剛過不久），分母仍是除權前的股數；除權後的股價直接
//! 除以它，股價淨值比會被低估（配股 10 元會只剩一半）。這裡算出要把每股淨值除以多少。

use std::collections::HashMap;

use anyhow::{Context, Result};
use jiff::civil::Date;
use jiff_sqlx::ToSqlx;
use rust_decimal::Decimal;

use crate::infra::database;

/// 每股股票股利低於這個數（元）不修正：稀釋不到 5%，小於淨值本身的季變動。
const MIN_STOCK_DIVIDEND: f64 = 0.5;

/// 季底在除權日之後這麼多天內的季報，新股多半還沒完成登記、仍視為未反映。
const REFLECT_DAYS: i32 = 15;

/// 只看最近這麼多天的除權：最晚到下一期年報（隔年 3/31）公布也夠涵蓋。
const LOOKBACK_DAYS: i32 = 300;

/// `$1` 日期、`$2` 回看天數、`$3` 最低股票股利、`$4` 反映天數。
///
/// 同一除權日可能同時有單期列與年度合計列，取較大的股票股利、只算一次。每股淨值對應最新一期有淨值的
/// 季報；期間內有多次除權時倍數相乘。
const DILUTIONS_SQL: &str = r#"
WITH events AS MATERIALIZED (
    SELECT d.security_code,
           to_date(d."ex-dividend_date2", 'YYYY-MM-DD') AS ex_date,
           MAX(d.stock_dividend) AS stock_dividend
    FROM dividend d
    WHERE d.stock_dividend >= $3::numeric
      AND d."ex-dividend_date2" ~ '^\d{4}-\d{2}-\d{2}$'
      AND d."ex-dividend_date2" > to_char($1::date - $2::int, 'YYYY-MM-DD')
      AND d."ex-dividend_date2" <= to_char($1::date, 'YYYY-MM-DD')
    GROUP BY 1, 2
)
SELECT e.security_code, ROUND(EXP(SUM(LN(1 + e.stock_dividend / 10))), 8)
FROM events e
CROSS JOIN LATERAL (
    SELECT (make_date(f.year::int, RIGHT(f.quarter, 1)::int * 3, 1)
            + INTERVAL '1 month' - INTERVAL '1 day')::date AS quarter_end
    FROM financial_statement f
    WHERE f.security_code = e.security_code
      AND f.quarter IN ('Q1', 'Q2', 'Q3', 'Q4')
      AND f.net_asset_value_per_share > 0
    ORDER BY f.year DESC, f.quarter DESC
    LIMIT 1
) r
WHERE r.quarter_end < e.ex_date + $4::int
GROUP BY e.security_code
"#;

/// `date` 當天每股淨值還沒反映配股的股票與稀釋倍數（1 ＋ 配股率），沒有列出的不必修正。
///
/// # Errors
///
/// 資料庫查詢失敗時回傳錯誤。
pub async fn fetch_dilutions(date: Date) -> Result<HashMap<String, Decimal>> {
    let rows: Vec<(String, Decimal)> = sqlx::query_as(DILUTIONS_SQL)
        .bind(date.to_sqlx())
        .bind(LOOKBACK_DAYS)
        .bind(MIN_STOCK_DIVIDEND)
        .bind(REFLECT_DAYS)
        .fetch_all(database::get_connection())
        .await
        .with_context(|| format!("查詢 {date} 的配股稀釋倍數失敗"))?;
    Ok(rows.into_iter().collect())
}

#[cfg(test)]
mod tests;
