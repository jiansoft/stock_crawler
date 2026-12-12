//! `financial_statement` 的寫入：單筆／批次 upsert、EPS 與 ROE／ROA 更新、
//! 以 Yahoo 三大報表校正與補缺。

use anyhow::{Result, anyhow};
use sqlx::{QueryBuilder, postgres::PgQueryResult};

use super::FinancialStatement;
use super::book_value_refresh::{BookValueCorrection, refresh_price_to_book};
use crate::{
    core::{declare::Quarter, util::datetime::ReportQuarter},
    infra::database,
};

/// 以同季三大報表校正誤植成前一季的每股淨值與 EPS。
///
/// 判斷依據是每股淨值與前一季完全相同、且與資產負債表不同；EPS 只有也與前一季相同時才改，
/// 已由官方季報寫入的 EPS 不動。91 開頭的存託憑證 Yahoo 以不同股數計算每股淨值
/// （911622 一律是官方的 2 倍），不校正。每股淨值是 0 的列不算「停在前一季」：兩季都是 0 時
/// EPS 剛好相同就會被換成 Yahoo 的值（2018～2019 年曾把 1309 的 1.17 換成 0），
/// 補 0 交給 [`fill_zero_from_yahoo`]，它不動 EPS。
const REPAIR_LAGGING_PER_SHARE_SQL: &str = r#"
UPDATE financial_statement AS f
SET net_asset_value_per_share = b.book_value_per_share,
    earnings_per_share = CASE
        WHEN f.earnings_per_share = p.earnings_per_share AND i.eps IS NOT NULL THEN i.eps
        ELSE f.earnings_per_share
    END,
    updated_time = now()
FROM financial_statement AS p
JOIN balance_sheet AS b
    ON b.stock_symbol = p.security_code
    AND b.fiscal_year = $1 AND b.quarter = $2
    AND b.period_type = 'single' AND b.source = 'yahoo'
LEFT JOIN income_statement AS i
    ON i.stock_symbol = p.security_code
    AND i.fiscal_year = $1 AND i.quarter = $2
    AND i.period_type = 'single' AND i.source = 'yahoo'
WHERE f.year = $1 AND f.quarter = $2
    AND p.security_code = f.security_code
    AND p.year = $3 AND p.quarter = $4
    AND f.net_asset_value_per_share = p.net_asset_value_per_share
    AND f.net_asset_value_per_share <> 0
    AND b.book_value_per_share <> 0
    AND b.book_value_per_share <> f.net_asset_value_per_share
    AND f.security_code NOT LIKE '91%'
RETURNING f.security_code, f."year" AS year, f.quarter,
    p.net_asset_value_per_share AS old_value, f.net_asset_value_per_share AS new_value
"#;

/// 校正誤植成前一季數值的每股淨值與 EPS，回傳校正的列數。
///
/// 同一個交易內一併重算校正前用錯淨值算出的日線股價淨值比、歷史紀錄與淨值比分位
/// （見 [`refresh_price_to_book`]）。
///
/// # Errors
/// SQL 執行失敗時回傳錯誤，交易回滾、什麼都不改。
pub async fn repair_lagging_per_share(year: i32, quarter: Quarter) -> Result<u64> {
    let previous = ReportQuarter::new(year, quarter).previous();
    let mut tx = database::get_connection().begin().await?;
    let corrections: Vec<BookValueCorrection> = sqlx::query_as(REPAIR_LAGGING_PER_SHARE_SQL)
        .bind(year)
        .bind(quarter.to_string())
        .bind(previous.year)
        .bind(previous.quarter.to_string())
        .fetch_all(&mut *tx)
        .await?;
    let refresh = refresh_price_to_book(&mut tx, &corrections).await?;
    tx.commit().await?;
    if !corrections.is_empty() {
        tracing::info!(
            "{year} {quarter} 校正每股淨值 {} 列，重算日線淨值比 {} 列、歷史紀錄 {} 列、淨值比分位 {} 列",
            corrections.len(),
            refresh.daily_quotes,
            refresh.history_records,
            refresh.percentiles
        );
    }
    Ok(corrections.len() as u64)
}

/// 以 Yahoo 三大報表補齊指定期別仍為 0 的財報欄位。
///
/// 參數：`$1` 年度、`$2` 財報期別（季報 `Q1`～`Q4`、年報空字串）、`$3`／`$4` 損益表的
/// `period_type` 與 `quarter`（季報 `single`＋同季、年報 `annual`＋`A`）、`$5` 資產負債表季別
/// （季報同季、年報 `Q4`）。只改原值為 0 的欄位：
/// - 毛利率、營益率、稅前／稅後淨利率：損益表金額 ÷ 營收（營收 > 0 才算），四捨五入到小數兩位；
///   金融保險業（產業 17）官方不揭露毛利率與營益率，這兩欄不補。
/// - 每股營收、每股稅前盈餘：損益表的每股數字。
/// - 每股淨值：資產負債表的每股淨值；91 開頭的存託憑證 Yahoo 以不同股數計算，不補。
const FILL_ZERO_FROM_YAHOO_SQL: &str = r#"
WITH src AS (
    SELECT f.serial,
        COALESCE(st.stock_industry_id = 17, false) AS financial,
        f.security_code LIKE '91%' AS depositary,
        round(i.gross_profit * 100.0 / i.revenue, 2) AS gross_margin,
        round(i.operating_profit * 100.0 / i.revenue, 2) AS operating_margin,
        round(i.profit_before_tax * 100.0 / i.revenue, 2) AS pre_tax_margin,
        round(i.net_income * 100.0 / i.revenue, 2) AS net_margin,
        i.revenue_per_share,
        i.profit_before_tax_per_share,
        NULLIF(b.book_value_per_share, 0) AS book_value_per_share,
        NULLIF(q4.net_asset_value_per_share, 0) AS q4_book_value
    FROM financial_statement AS f
    LEFT JOIN stocks AS st ON st.stock_symbol = f.security_code
    LEFT JOIN financial_statement AS q4
        ON $2::text = '' AND q4.security_code = f.security_code
        AND q4.year = f.year AND q4.quarter = 'Q4'
    LEFT JOIN income_statement AS i
        ON i.stock_symbol = f.security_code
        AND i.fiscal_year = $1::int AND i.period_type = $3::text AND i.quarter = $4::text
        AND i.source = 'yahoo' AND i.revenue > 0
    LEFT JOIN balance_sheet AS b
        ON b.stock_symbol = f.security_code
        AND b.fiscal_year = $1::int AND b.quarter = $5::text
        AND b.period_type = 'single' AND b.source = 'yahoo'
    WHERE f.year = $1::int AND f.quarter = $2::text
        AND (i.stock_symbol IS NOT NULL OR b.stock_symbol IS NOT NULL OR q4.serial IS NOT NULL)
), next AS (
    SELECT f.serial,
        CASE WHEN f.gross_profit = 0 AND NOT s.financial
            THEN COALESCE(s.gross_margin, 0) ELSE f.gross_profit END AS gross_profit,
        CASE WHEN f.operating_profit_margin = 0 AND NOT s.financial
            THEN COALESCE(s.operating_margin, 0) ELSE f.operating_profit_margin END AS operating_profit_margin,
        CASE WHEN f."pre-tax_income" = 0
            THEN COALESCE(s.pre_tax_margin, 0) ELSE f."pre-tax_income" END AS pre_tax_income,
        CASE WHEN f.net_income = 0
            THEN COALESCE(s.net_margin, 0) ELSE f.net_income END AS net_income,
        CASE WHEN f.sales_per_share = 0
            THEN COALESCE(s.revenue_per_share, 0) ELSE f.sales_per_share END AS sales_per_share,
        CASE WHEN f.profit_before_tax = 0
            THEN COALESCE(s.profit_before_tax_per_share, 0) ELSE f.profit_before_tax END AS profit_before_tax,
        CASE WHEN f.net_asset_value_per_share = 0
            THEN COALESCE(CASE WHEN NOT s.depositary THEN s.book_value_per_share END, s.q4_book_value, 0)
            ELSE f.net_asset_value_per_share END AS net_asset_value_per_share
    FROM financial_statement AS f
    JOIN src AS s ON s.serial = f.serial
)
UPDATE financial_statement AS f
SET gross_profit = n.gross_profit,
    operating_profit_margin = n.operating_profit_margin,
    "pre-tax_income" = n.pre_tax_income,
    net_income = n.net_income,
    sales_per_share = n.sales_per_share,
    profit_before_tax = n.profit_before_tax,
    net_asset_value_per_share = n.net_asset_value_per_share,
    updated_time = now()
FROM next AS n
WHERE f.serial = n.serial
    AND (f.gross_profit, f.operating_profit_margin, f."pre-tax_income", f.net_income,
         f.sales_per_share, f.profit_before_tax, f.net_asset_value_per_share)
        IS DISTINCT FROM
        (n.gross_profit, n.operating_profit_margin, n.pre_tax_income, n.net_income,
         n.sales_per_share, n.profit_before_tax, n.net_asset_value_per_share)
"#;

/// 以 Yahoo 三大報表補齊指定期別仍為 0 的財報欄位，回傳更新的列數。
///
/// `quarter` 為 `None` 時處理年報（`quarter = ''`），用年度損益表與 Q4 資產負債表；
/// Yahoo 沒有 Q4 資產負債表時，每股淨值沿用同年 Q4 季報（年底淨值就是 Q4 季底淨值，存託憑證也適用）。
///
/// # Errors
/// SQL 執行失敗時回傳錯誤。
pub async fn fill_zero_from_yahoo(year: i32, quarter: Option<Quarter>) -> Result<u64> {
    let (statement_quarter, income_period, income_quarter, balance_quarter) = match quarter {
        Some(quarter) => {
            let quarter = quarter.to_string();
            (quarter.clone(), "single", quarter.clone(), quarter)
        }
        None => (String::new(), "annual", "A".to_string(), "Q4".to_string()),
    };
    let result = sqlx::query(FILL_ZERO_FROM_YAHOO_SQL)
        .bind(year)
        .bind(statement_quarter)
        .bind(income_period)
        .bind(income_quarter)
        .bind(balance_quarter)
        .execute(database::get_connection())
        .await?;
    Ok(result.rows_affected())
}

impl FinancialStatement {
    /// 新增或更新單筆財報資料（以 `security_code + year + quarter` 為鍵）。
    ///
    /// # Errors
    /// 當 SQL 執行失敗時回傳錯誤。
    pub async fn upsert(self) -> Result<PgQueryResult> {
        let sql = r#"
INSERT INTO financial_statement (
    security_code, "year", quarter, gross_profit, operating_profit_margin,
    "pre-tax_income", net_income, net_asset_value_per_share, sales_per_share,
    earnings_per_share, profit_before_tax, return_on_equity, return_on_assets,
    created_time, updated_time)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15)
ON CONFLICT (security_code,"year",quarter) DO UPDATE SET
    gross_profit = EXCLUDED.gross_profit,
    operating_profit_margin = EXCLUDED.operating_profit_margin,
    "pre-tax_income" = EXCLUDED."pre-tax_income",
    net_income = EXCLUDED.net_income,
    net_asset_value_per_share = EXCLUDED.net_asset_value_per_share,
    sales_per_share = EXCLUDED.sales_per_share,
    earnings_per_share = EXCLUDED.earnings_per_share,
    profit_before_tax = EXCLUDED.profit_before_tax,
    return_on_equity = EXCLUDED.return_on_equity,
    return_on_assets = EXCLUDED.return_on_assets,
    updated_time = EXCLUDED.updated_time;
"#;
        sqlx::query(sql)
            .bind(&self.security_code)
            .bind(self.year)
            .bind(&self.quarter)
            .bind(self.gross_profit)
            .bind(self.operating_profit_margin)
            .bind(self.pre_tax_income)
            .bind(self.net_income)
            .bind(self.net_asset_value_per_share)
            .bind(self.sales_per_share)
            .bind(self.earnings_per_share)
            .bind(self.profit_before_tax)
            .bind(self.return_on_equity)
            .bind(self.return_on_assets)
            .bind(self.created_time)
            .bind(self.updated_time)
            .execute(database::get_connection())
            .await
            .map_err(|why| {
                anyhow!(
                    "Failed to upsert({:#?}) from database\nsql:{}\n {:?}",
                    self,
                    sql,
                    why
                )
            })
    }

    /// 批次新增或更新多筆財報資料（以 `security_code + year + quarter` 為鍵）。
    ///
    /// 此函式使用 SQLx 的 `QueryBuilder::push_values` 建立多值 `INSERT` 語句，
    /// 並在主鍵衝突時執行對應的欄位更新。相較於單筆逐次寫入，批次寫入能顯著降低資料庫連線延遲。
    ///
    /// # 參數
    /// * `statements` - 要寫入的財報實體清單。
    ///
    /// # 錯誤
    /// 當 SQL 執行失敗或傳入清單為空時回傳錯誤。
    pub async fn batch_upsert(statements: &[Self]) -> Result<PgQueryResult> {
        if statements.is_empty() {
            return Err(anyhow!("Cannot batch_upsert empty statements slice"));
        }

        // 1. 初始化 QueryBuilder 並定義基本 INSERT 欄位
        let mut query_builder = QueryBuilder::new(
            r#"
INSERT INTO financial_statement (
    security_code, "year", quarter, gross_profit, operating_profit_margin,
    "pre-tax_income", net_income, net_asset_value_per_share, sales_per_share,
    earnings_per_share, profit_before_tax, return_on_equity, return_on_assets,
    created_time, updated_time)
"#,
        );

        // 2. 批次推入資料列與對應參數綁定
        query_builder.push_values(statements, |mut b, item| {
            b.push_bind(&item.security_code)
                .push_bind(item.year)
                .push_bind(&item.quarter)
                .push_bind(item.gross_profit)
                .push_bind(item.operating_profit_margin)
                .push_bind(item.pre_tax_income)
                .push_bind(item.net_income)
                .push_bind(item.net_asset_value_per_share)
                .push_bind(item.sales_per_share)
                .push_bind(item.earnings_per_share)
                .push_bind(item.profit_before_tax)
                .push_bind(item.return_on_equity)
                .push_bind(item.return_on_assets)
                .push_bind(item.created_time)
                .push_bind(item.updated_time);
        });

        // 3. 串接衝突更新子句 (Conflict Resolution)
        // Yahoo 基本資料頁沒有稅後淨利率、每股營收、每股稅前盈餘，對應欄位一律是 0；
        // 這三欄新值為 0 時保留原值，避免把既有資料蓋成 0。
        query_builder.push(
            r#"
ON CONFLICT (security_code,"year",quarter) DO UPDATE SET
    gross_profit = EXCLUDED.gross_profit,
    operating_profit_margin = EXCLUDED.operating_profit_margin,
    "pre-tax_income" = EXCLUDED."pre-tax_income",
    net_income = COALESCE(NULLIF(EXCLUDED.net_income, 0), financial_statement.net_income),
    net_asset_value_per_share = EXCLUDED.net_asset_value_per_share,
    sales_per_share = COALESCE(NULLIF(EXCLUDED.sales_per_share, 0), financial_statement.sales_per_share),
    earnings_per_share = EXCLUDED.earnings_per_share,
    profit_before_tax = COALESCE(NULLIF(EXCLUDED.profit_before_tax, 0), financial_statement.profit_before_tax),
    return_on_equity = EXCLUDED.return_on_equity,
    return_on_assets = EXCLUDED.return_on_assets,
    updated_time = EXCLUDED.updated_time;
"#,
        );

        // 4. 建立並執行查詢
        let query = query_builder.build();
        query
            .execute(database::get_connection())
            .await
            .map_err(|why| anyhow!("Failed to batch_upsert statements from database: {:?}", why))
    }

    /// 僅新增或更新每股盈餘欄位。
    ///
    /// 適合只抓到 EPS 的資料來源，避免覆寫其他欄位。
    ///
    /// # Errors
    /// 當 SQL 執行失敗時回傳錯誤。
    pub async fn upsert_earnings_per_share(&self) -> Result<PgQueryResult> {
        let sql = r#"
INSERT INTO financial_statement (
    security_code, "year", quarter, earnings_per_share, created_time, updated_time)
VALUES ($1, $2, $3, $4, $5, $6)
ON CONFLICT (security_code,"year",quarter)
DO UPDATE SET 
    earnings_per_share = excluded.earnings_per_share,
    updated_time = EXCLUDED.updated_time;
"#;
        sqlx::query(sql)
            .bind(&self.security_code)
            .bind(self.year)
            .bind(&self.quarter)
            .bind(self.earnings_per_share)
            .bind(self.created_time)
            .bind(self.updated_time)
            .execute(database::get_connection())
            .await
            .map_err(|why| {
                anyhow!(
                    "Failed to upsert_earnings_per_share({:#?}) from database\nsql:{}\n {:?}",
                    self,
                    sql,
                    why
                )
            })
    }

    /// 補寫年度匯總 EPS（`quarter = ''`）。
    ///
    /// # Errors
    /// 當 SQL 執行失敗時回傳錯誤。
    pub async fn upsert_annual_eps(&self) -> Result<PgQueryResult> {
        let sql = r#"
INSERT INTO financial_statement (
    security_code, "year", quarter, earnings_per_share, profit_before_tax, sales_per_share, created_time, updated_time)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
ON CONFLICT (security_code,"year",quarter) DO NOTHING;
"#;
        sqlx::query(sql)
            .bind(&self.security_code)
            .bind(self.year)
            .bind(&self.quarter)
            .bind(self.earnings_per_share)
            .bind(self.profit_before_tax)
            .bind(self.sales_per_share)
            .bind(self.created_time)
            .bind(self.updated_time)
            .execute(database::get_connection())
            .await
            .map_err(|why| {
                anyhow!(
                    "Failed to upsert_annual_eps({:#?}) from database\nsql:{}\n {:?}",
                    self,
                    sql,
                    why
                )
            })
    }

    /// 更新既有財報列的 ROE 與 ROA。
    ///
    /// # Errors
    /// 當 SQL 執行失敗時回傳錯誤。
    pub async fn update_roe_roa(&self) -> Result<PgQueryResult> {
        let sql = r#"
UPDATE
    financial_statement
SET
    return_on_equity = $4, return_on_assets = $5, updated_time = $6
WHERE
    security_code = $1 AND "year" = $2 AND quarter = $3
"#;
        sqlx::query(sql)
            .bind(&self.security_code)
            .bind(self.year)
            .bind(&self.quarter)
            .bind(self.return_on_equity)
            .bind(self.return_on_assets)
            .bind(self.updated_time)
            .execute(database::get_connection())
            .await
            .map_err(|why| {
                anyhow!(
                    "Failed to update_roe_roa({:#?}) from database\nsql:{}\n {:?}",
                    self,
                    sql,
                    why
                )
            })
    }
}
