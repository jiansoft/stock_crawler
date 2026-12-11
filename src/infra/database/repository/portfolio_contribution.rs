//! 持股損益貢獻的 PostgreSQL 查詢：範圍內每批持股的期初、期末價值與期間股利。

use anyhow::{Context, Result};
use async_trait::async_trait;
use jiff::civil::Date;
use jiff_sqlx::ToSqlx;

use crate::{
    domain::portfolio::contribution::{LotChange, PortfolioContributionQuery},
    domain::portfolio::view::HoldingView,
    infra::database::{
        self,
        repository::{holding_view, portfolio::PgPortfolioRepository},
    },
};

/// 期間 `$2`（不含）～`$3`（含）的批次：期末仍持有、或在期間內賣出（賣出未撤銷）的；`$1` 為會員。
///
/// - 期初：`$2` 以後才買的用買進成本（`holding_cost` 為負數），否則用 `$2` 當天以前最後一筆收盤 × 股數。
/// - 期末：期間內賣出的依股數分攤該次賣出金額，其餘用 `$3` 當天以前最後一筆收盤 × 股數。
/// - 股利：現金股利看除息日、股票股利看除權日落在期間內（`dividend` 的日期是 `YYYY-MM-DD` 文字）。
const LOTS_SQL: &str = r#"
WITH lots AS (
    SELECT o.serial, o.security_code, o.share_quantity::float8 AS shares, o.date AS bought,
           (-o.holding_cost)::float8 AS cost, sh.date AS sold_on,
           CASE WHEN sh.number_of_shares_traded > 0
                THEN (sh.amount * o.share_quantity / sh.number_of_shares_traded)::float8 END AS proceeds
    FROM stock_ownership_details o
    LEFT JOIN sell_history sh ON o.is_sold AND sh.serial = o.sell_history_serial AND NOT sh.is_reverted
    WHERE o.member_id = ANY($1) AND o.date <= $3 AND o.share_quantity > 0
      AND (NOT o.is_sold OR (sh.date > $2 AND sh.date <= $3))
)
SELECT l.security_code::text AS symbol, COALESCE(s."Name", l.security_code::text) AS name,
       CASE WHEN l.bought > $2 THEN l.cost ELSE l.shares * ps.close END AS start_value,
       CASE WHEN l.sold_on IS NOT NULL THEN l.proceeds ELSE l.shares * pe.close END AS end_value,
       COALESCE(dv.amount, 0) AS dividends,
       l.sold_on IS NOT NULL AS sold
FROM lots l
LEFT JOIN stocks s ON s.stock_symbol = l.security_code
LEFT JOIN LATERAL (
    SELECT "ClosingPrice"::float8 AS close FROM "DailyQuotes"
    WHERE stock_symbol = l.security_code AND "Date" <= $2 AND "ClosingPrice" > 0
    ORDER BY "Date" DESC LIMIT 1
) ps ON true
LEFT JOIN LATERAL (
    SELECT "ClosingPrice"::float8 AS close FROM "DailyQuotes"
    WHERE stock_symbol = l.security_code AND "Date" <= $3 AND "ClosingPrice" > 0
    ORDER BY "Date" DESC LIMIT 1
) pe ON true
LEFT JOIN LATERAL (
    SELECT SUM(CASE WHEN d."ex-dividend_date1" > $2::text AND d."ex-dividend_date1" <= $3::text THEN m.cash ELSE 0 END
             + CASE WHEN d."ex-dividend_date2" > $2::text AND d."ex-dividend_date2" <= $3::text THEN m.stock_money ELSE 0 END
           )::float8 AS amount
    FROM dividend_record_detail_more m
    JOIN dividend d ON d.serial = m.dividend_serial
    WHERE m.stock_ownership_details_serial = l.serial
) dv ON true
ORDER BY l.security_code, l.serial
"#;

#[async_trait]
impl PortfolioContributionQuery for PgPortfolioRepository {
    async fn fetch_lot_changes(
        &self,
        view: &HoldingView,
        from: Date,
        to: Date,
    ) -> Result<Vec<LotChange>> {
        let members = holding_view::member_ids(view).await?;
        let rows: Vec<(String, String, Option<f64>, Option<f64>, f64, bool)> =
            sqlx::query_as(LOTS_SQL)
                .bind(&members)
                .bind(from.to_sqlx())
                .bind(to.to_sqlx())
                .fetch_all(database::get_connection())
                .await
                .with_context(|| {
                    format!("Failed to fetch portfolio lot changes view={view:?} {from}～{to}")
                })?;
        Ok(rows
            .into_iter()
            .map(
                |(symbol, name, start_value, end_value, dividends, sold)| LotChange {
                    symbol,
                    name: name.replace("&amp;", "&"),
                    start_value,
                    end_value,
                    dividends,
                    sold,
                },
            )
            .collect())
    }
}
