//! 策略換股紀錄（[`StrategyRebalanceRepository`]）的 PostgreSQL 實作。

use anyhow::{Context, Result};
use async_trait::async_trait;
use jiff_sqlx::ToSqlx;

use crate::domain::strategy::rebalance::{
    RecordedHolding, StrategyRebalanceRecord, StrategyRebalanceRepository,
};
use crate::infra::database;

/// 寫入一次換股；同策略同一天已有紀錄時不覆蓋。
const SAVE_SQL: &str = r#"
INSERT INTO strategy_rebalance
    (preset_name, date, query, hold_days, etf_weight, cash, market_filtered, symbols, names, weights,
     paper)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
ON CONFLICT (preset_name, date) DO NOTHING
"#;

/// 指定策略的全部換股紀錄，依換股日由舊到新。
const LIST_SQL: &str = r#"
SELECT date, query, hold_days, etf_weight, cash, market_filtered, symbols, names, weights, paper
FROM strategy_rebalance
WHERE preset_name = $1
ORDER BY date
"#;

/// [`LIST_SQL`] 的一列（日期為 `jiff_sqlx` 的線路型別）。
type RecordRow = (
    jiff_sqlx::Date,
    String,
    i16,
    i16,
    f64,
    bool,
    Vec<String>,
    Vec<Option<String>>,
    Vec<f64>,
    bool,
);

/// 基於 PostgreSQL `strategy_rebalance` 表的換股紀錄倉儲。
#[derive(Debug, Default, Clone, Copy)]
pub struct PgStrategyRebalanceRepository;

impl PgStrategyRebalanceRepository {
    /// 建立倉儲。
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl StrategyRebalanceRepository for PgStrategyRebalanceRepository {
    async fn save(&self, record: &StrategyRebalanceRecord) -> Result<bool> {
        let symbols: Vec<&str> = record
            .holdings
            .iter()
            .map(|holding| holding.symbol.as_str())
            .collect();
        let names: Vec<Option<&str>> = record
            .holdings
            .iter()
            .map(|holding| holding.name.as_deref())
            .collect();
        let weights: Vec<f64> = record
            .holdings
            .iter()
            .map(|holding| holding.weight)
            .collect();
        let result = sqlx::query(SAVE_SQL)
            .bind(&record.preset_name)
            .bind(record.date.to_sqlx())
            .bind(&record.query)
            .bind(i16::try_from(record.hold_days).unwrap_or(i16::MAX))
            .bind(i16::from(record.etf_weight))
            .bind(record.cash)
            .bind(record.market_filtered)
            .bind(&symbols)
            .bind(&names)
            .bind(&weights)
            .bind(record.paper)
            .execute(database::get_connection())
            .await
            .context("寫入策略換股紀錄失敗")?;
        Ok(result.rows_affected() > 0)
    }

    async fn list(&self, preset_name: &str) -> Result<Vec<StrategyRebalanceRecord>> {
        let rows: Vec<RecordRow> = sqlx::query_as(LIST_SQL)
            .bind(preset_name)
            .fetch_all(database::get_connection())
            .await
            .context("讀取策略換股紀錄失敗")?;
        Ok(rows
            .into_iter()
            .map(
                |(
                    date,
                    query,
                    hold_days,
                    etf_weight,
                    cash,
                    market_filtered,
                    symbols,
                    names,
                    weights,
                    paper,
                )| {
                    StrategyRebalanceRecord {
                        preset_name: preset_name.to_owned(),
                        date: date.to_jiff(),
                        query,
                        hold_days: u16::try_from(hold_days).unwrap_or_default(),
                        etf_weight: u8::try_from(etf_weight).unwrap_or_default(),
                        cash,
                        market_filtered,
                        paper,
                        holdings: symbols
                            .into_iter()
                            .zip(names)
                            .zip(weights)
                            .map(|((symbol, name), weight)| RecordedHolding {
                                symbol,
                                name,
                                weight,
                            })
                            .collect(),
                    }
                },
            )
            .collect())
    }
}

#[cfg(test)]
mod tests;
