//! 季報每股淨值被校正後，重算當時用錯淨值算出的日線股價淨值比、歷史最高／最低淨值比紀錄與淨值比分位。
//!
//! 日線淨值比在寫入當下用的是 `stocks` 的最新一季淨值；季報淨值事後被校正，已寫入的淨值比不會跟著改
//! （第 53 輪 6669 2025Q2 532.13 → 489.35 時，2025-08～11 的淨值比是手動重算的）。
//! 這裡以同一個交易把三張表一起改掉。

use rust_decimal::Decimal;
use sqlx::{Postgres, Transaction};

use crate::infra::database::repository::pb_percentile::{MIN_PB_SAMPLES, PB_PERCENTILE_YEARS};

/// 一筆被校正的季報每股淨值。
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct BookValueCorrection {
    /// 股票代號。
    pub security_code: String,
    /// 財報年度。
    pub year: i64,
    /// 季別（`Q1`～`Q4`）。
    pub quarter: String,
    /// 校正前（誤植）的每股淨值。
    pub old_value: Decimal,
    /// 校正後的每股淨值。
    pub new_value: Decimal,
}

/// 各段 SQL 共用的修正期間：從該季季報寫入日到下一季季報寫入日（還沒有時到今天）再加 30 天，
/// 這段期間 `stocks` 用的是該季淨值。`symbols` 把同一檔的多段合併成一段，給歷史紀錄與分位用。
///
/// 參數：`$1`～`$5` 依序為股票代號、年度、季別、舊淨值、新淨值的陣列。
macro_rules! correction_windows {
    () => {
        r#"
WITH corrected AS (
    SELECT *
    FROM unnest($1::text[], $2::bigint[], $3::text[], $4::numeric[], $5::numeric[])
        AS c(security_code, "year", quarter, old_value, new_value)
    WHERE old_value <> 0 AND new_value <> 0
), windows AS (
    SELECT c.security_code, c.old_value, c.new_value,
        f.created_time::date AS win_from,
        COALESCE(nx.created_time::date, current_date) + 30 AS win_to
    FROM corrected AS c
    JOIN financial_statement AS f
        ON f.security_code = c.security_code AND f."year" = c."year" AND f.quarter = c.quarter
    LEFT JOIN financial_statement AS nx
        ON nx.security_code = c.security_code
        AND nx."year" = CASE WHEN c.quarter = 'Q4' THEN c."year" + 1 ELSE c."year" END
        AND nx.quarter = CASE c.quarter
            WHEN 'Q1' THEN 'Q2' WHEN 'Q2' THEN 'Q3' WHEN 'Q3' THEN 'Q4' ELSE 'Q1' END
), symbols AS (
    SELECT security_code, min(win_from) AS win_from, max(win_to) AS win_to
    FROM windows
    GROUP BY security_code
)
"#
    };
}

/// 期間內、淨值比正好等於「收盤 ÷ 舊淨值」（四捨五入到小數四位）的日線，改為以新淨值計算。
/// 只認得出用舊淨值算的列：官方公布的淨值比或已重算過的不會再動。
const DAILY_QUOTES_SQL: &str = concat!(
    correction_windows!(),
    r#"
UPDATE "DailyQuotes" AS q
SET "price-to-book_ratio" = round(q."price-to-book_ratio" * w.old_value / w.new_value, 4)
FROM windows AS w
WHERE q.stock_symbol = w.security_code
    AND q."Date" BETWEEN w.win_from AND w.win_to
    AND q."ClosingPrice" > 0
    AND abs(q."price-to-book_ratio" - round(q."ClosingPrice" / w.old_value, 4)) <= 0.0001
"#
);

/// 歷史最高／最低淨值比的紀錄日落在修正期間的，以重算後的日線重新找極值。
const HISTORY_RECORD_SQL: &str = concat!(
    correction_windows!(),
    r#"
UPDATE quote_history_record AS r
SET "minimum_price-to-book_ratio" = CASE
        WHEN r."minimum_price-to-book_ratio_date_on" BETWEEN s.win_from AND s.win_to THEN lo.pb
        ELSE r."minimum_price-to-book_ratio" END,
    "minimum_price-to-book_ratio_date_on" = CASE
        WHEN r."minimum_price-to-book_ratio_date_on" BETWEEN s.win_from AND s.win_to THEN lo.date
        ELSE r."minimum_price-to-book_ratio_date_on" END,
    "maximum_price-to-book_ratio" = CASE
        WHEN r."maximum_price-to-book_ratio_date_on" BETWEEN s.win_from AND s.win_to THEN hi.pb
        ELSE r."maximum_price-to-book_ratio" END,
    "maximum_price-to-book_ratio_date_on" = CASE
        WHEN r."maximum_price-to-book_ratio_date_on" BETWEEN s.win_from AND s.win_to THEN hi.date
        ELSE r."maximum_price-to-book_ratio_date_on" END
FROM symbols AS s
CROSS JOIN LATERAL (
    SELECT round(q."price-to-book_ratio", 4) AS pb, q."Date" AS date
    FROM "DailyQuotes" AS q
    WHERE q.stock_symbol = s.security_code AND q."price-to-book_ratio" > 0
    ORDER BY 1, 2
    LIMIT 1
) AS lo
CROSS JOIN LATERAL (
    SELECT round(q."price-to-book_ratio", 4) AS pb, q."Date" AS date
    FROM "DailyQuotes" AS q
    WHERE q.stock_symbol = s.security_code AND q."price-to-book_ratio" > 0
    ORDER BY 1 DESC, 2
    LIMIT 1
) AS hi
WHERE r.security_code = s.security_code
    AND (r."minimum_price-to-book_ratio_date_on" BETWEEN s.win_from AND s.win_to
        OR r."maximum_price-to-book_ratio_date_on" BETWEEN s.win_from AND s.win_to)
"#
);

/// 刪除修正期間起每天的淨值比分位，由 [`INSERT_PERCENTILES_SQL`] 重寫。
const DELETE_PERCENTILES_SQL: &str = concat!(
    correction_windows!(),
    r#"
DELETE FROM daily_pb_percentile AS p
USING symbols AS s
WHERE p.stock_symbol = s.security_code AND p.date >= s.win_from
"#
);

/// 與 `PgPbPercentileRepository::replace_range` 相同的算法，只算被校正的股票、修正期間起每一天。
/// `$6` 為往回看的年數、`$7` 為最少樣本數。
const INSERT_PERCENTILES_SQL: &str = concat!(
    correction_windows!(),
    r#"
, hist AS MATERIALIZED (
    SELECT q.stock_symbol, q."Date" AS date, q."price-to-book_ratio"::float8 AS pb
    FROM "DailyQuotes" AS q
    JOIN stocks AS st
        ON st.stock_symbol = q.stock_symbol AND st.stock_exchange_market_id IN (2, 4)
    JOIN symbols AS s ON s.security_code = q.stock_symbol
    WHERE q."Date" > s.win_from - make_interval(years => $6::int)
        AND q."price-to-book_ratio" > 0
)
INSERT INTO daily_pb_percentile (date, stock_symbol, pb, pb_percentile, samples)
SELECT t.date, t.stock_symbol, ROUND(t.pb::numeric, 2),
       ROUND((COUNT(*) FILTER (WHERE h.pb < t.pb) * 100.0 / (COUNT(*) - 1))::numeric, 2),
       COUNT(*)::smallint
FROM hist AS t
JOIN symbols AS s ON s.security_code = t.stock_symbol
JOIN hist AS h
    ON h.stock_symbol = t.stock_symbol
    AND h.date > t.date - make_interval(years => $6::int)
    AND h.date <= t.date
WHERE t.date >= s.win_from
GROUP BY t.date, t.stock_symbol, t.pb
HAVING COUNT(*) >= $7
"#
);

/// 重算結果：各表更新的列數。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PriceToBookRefresh {
    /// 改為以新淨值計算的日線列數。
    pub daily_quotes: u64,
    /// 重找極值的歷史紀錄列數。
    pub history_records: u64,
    /// 重寫的淨值比分位列數。
    pub percentiles: u64,
}

/// 在呼叫端的交易內重算 `corrections` 影響到的日線淨值比、歷史紀錄與淨值比分位。
///
/// # Errors
/// 任一段 SQL 失敗時回傳錯誤，呼叫端的交易應回滾。
pub async fn refresh_price_to_book(
    tx: &mut Transaction<'_, Postgres>,
    corrections: &[BookValueCorrection],
) -> sqlx::Result<PriceToBookRefresh> {
    let mut refresh = PriceToBookRefresh::default();
    if corrections.is_empty() {
        return Ok(refresh);
    }
    let codes: Vec<&str> = corrections
        .iter()
        .map(|c| c.security_code.as_str())
        .collect();
    let years: Vec<i64> = corrections.iter().map(|c| c.year).collect();
    let quarters: Vec<&str> = corrections.iter().map(|c| c.quarter.as_str()).collect();
    let old_values: Vec<Decimal> = corrections.iter().map(|c| c.old_value).collect();
    let new_values: Vec<Decimal> = corrections.iter().map(|c| c.new_value).collect();

    let bind_windows = |sql: &'static str| {
        sqlx::query(sql)
            .bind(codes.clone())
            .bind(years.clone())
            .bind(quarters.clone())
            .bind(old_values.clone())
            .bind(new_values.clone())
    };

    refresh.daily_quotes = bind_windows(DAILY_QUOTES_SQL)
        .execute(&mut **tx)
        .await?
        .rows_affected();
    refresh.history_records = bind_windows(HISTORY_RECORD_SQL)
        .execute(&mut **tx)
        .await?
        .rows_affected();
    bind_windows(DELETE_PERCENTILES_SQL)
        .execute(&mut **tx)
        .await?;
    refresh.percentiles = bind_windows(INSERT_PERCENTILES_SQL)
        .bind(PB_PERCENTILE_YEARS)
        .bind(MIN_PB_SAMPLES)
        .execute(&mut **tx)
        .await?
        .rows_affected();
    Ok(refresh)
}
