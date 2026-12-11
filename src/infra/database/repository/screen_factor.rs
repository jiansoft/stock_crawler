//! 每日選股因子（`daily_screen_factor`）：條件選股回測用的近 20 日平均成交金額與融資餘額變化。
//!
//! [`PgScreenFactorRepository::replace_range`] 收盤後算最近幾天、手動回補時一次算一段日期；條件選股回測
//! 讀這張表，沒有資料的日期改為當場計算。

use anyhow::{Context, Result};
use jiff::civil::Date;
use jiff_sqlx::ToSqlx;

use crate::infra::database;

/// 重算 `$1`～`$2`（含）每個交易日的選股因子，母體是當天有相對強度的股票。
///
/// 平均成交金額：含當天往前第 20 個有相對強度的交易日（不足 20 個時取最早一天）～當天的日線平均，與回測的
/// `liquidity_start` 相同；往前多讀 60 個日曆天，足夠涵蓋 20 個交易日與春節連假。融資變化：只用前一日（含）
/// 以前 10 天內最近一筆，對同一檔往前第 20 筆；沒有資料或基期為 0 時為 `NULL`。
const REPLACE_SCREEN_FACTORS_SQL: &str = r#"
WITH days AS MATERIALIZED (
    SELECT date, COALESCE(LAG(date, 19) OVER by_date, MIN(date) OVER by_date) AS liquidity_start
    FROM (
        SELECT DISTINCT date FROM daily_relative_strength
        WHERE date BETWEEN $1::date - 60 AND $2::date
    ) AS trading
    WINDOW by_date AS (ORDER BY date)
)
INSERT INTO daily_screen_factor (date, stock_symbol, avg_trade_value, margin_change_percent)
SELECT r.date, r.stock_symbol,
       (
           SELECT AVG(q."TradeValue")::float8 FROM "DailyQuotes" q
           WHERE q.stock_symbol = r.stock_symbol AND q."Date" BETWEEN d.liquidity_start AND r.date
       ),
       margin.change_percent
FROM daily_relative_strength r
JOIN days d ON d.date = r.date
LEFT JOIN LATERAL (
    SELECT (cur.margin_balance - base.margin_balance)::float8 * 100
               / NULLIF(base.margin_balance, 0)::float8 AS change_percent
    FROM (
        SELECT m."date", m.margin_balance FROM chip_daily m
        WHERE m.stock_symbol = r.stock_symbol AND m."date" < r.date AND m."date" >= r.date - 10
        ORDER BY m."date" DESC
        LIMIT 1
    ) cur
    CROSS JOIN LATERAL (
        SELECT b.margin_balance FROM chip_daily b
        WHERE b.stock_symbol = r.stock_symbol AND b."date" < cur."date"
        ORDER BY b."date" DESC
        OFFSET 19
        LIMIT 1
    ) base
) margin ON TRUE
WHERE r.date BETWEEN $1::date AND $2::date
"#;

/// `daily_screen_factor` 的 PostgreSQL 倉儲。
#[derive(Debug, Clone, Copy, Default)]
pub struct PgScreenFactorRepository;

impl PgScreenFactorRepository {
    /// 建立倉儲。
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// 重算 `from`～`to`（含）每個交易日的選股因子，回傳寫入列數。
    ///
    /// 同一個交易內先刪除這段日期再寫入；失敗時交易回滾，保留原本的資料。
    ///
    /// # Errors
    ///
    /// 資料庫查詢或寫入失敗時回傳錯誤。
    pub async fn replace_range(&self, from: Date, to: Date) -> Result<u64> {
        let mut tx = database::get_batch_connection().begin().await?;
        sqlx::query("DELETE FROM daily_screen_factor WHERE date BETWEEN $1 AND $2")
            .bind(from.to_sqlx())
            .bind(to.to_sqlx())
            .execute(&mut *tx)
            .await
            .context("清除 daily_screen_factor 失敗")?;
        let inserted = sqlx::query(REPLACE_SCREEN_FACTORS_SQL)
            .bind(from.to_sqlx())
            .bind(to.to_sqlx())
            .execute(&mut *tx)
            .await
            .context("寫入 daily_screen_factor 失敗")?
            .rows_affected();
        tx.commit().await.context("提交 daily_screen_factor 失敗")?;
        Ok(inserted)
    }
}
