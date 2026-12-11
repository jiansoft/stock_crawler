//! 條件選股回測的 SQL：回測主體（有、無籌碼條件兩版）；最新相對強度日等查詢在 [`lookup`]。

use super::super::signal_history::chip_streak_ctes;
use crate::infra::database::repository::relative_strength::rs_rank_order;

mod filtered;
mod lookup;
mod price;

use filtered::filtered_cte;
pub(super) use lookup::{FIRST_HOLDER_WEEK_SQL, HOLD_TRADE_VALUES_SQL, LATEST_RS_DATE_SQL};
use price::{horizon_return, open_to_open};

#[cfg(doc)]
use super::{ETF_BENCHMARK, portfolio::select_holdings};

/// 回測 SQL 的主體。`$1`／`$2` 起訖、`$3` 市場 id（0 為上市櫃全部）、`$4` 持有天數、`$5` 每期候選檔數、
/// `$6` 產業、`$7`／`$8` 相對強度上下限、`$9`／`$10` 訊號來源與種類、`$11` 大盤濾網均線天數
/// （`NULL` 為不濾）、`$12` 續抱的相對強度門檻（`NULL` 為不設）、`$13` 市場廣度門檻（%，`NULL` 為不濾）、
/// `$14` 換股日偏移（起日之後先跳過幾個交易日）、`$15` 流動性門檻（元，`NULL` 為不限）、`$16`
/// 候選股排序方式（見 [`super::RANK_BY`]）、`$17` 持股加權方式（見 [`super::portfolio::Weighting`]）、`$18`
/// 排除的產業名稱（`NULL` 為不排除）、`$19`～`$23` 基本面門檻（月營收年增率、連續年增月數、近 3 月
/// 年增率、每股盈餘、股東權益報酬率，`NULL` 為不篩）、`$24`～`$27` 財報三率與負債比（毛利率、營業
/// 利益率下限、是否只選三率三升、負債比上限）、`$28` 是否只選最新月營收創歷史新高、`$29` 最新月營收
/// 下限（千元，`NULL` 為不篩）、`$30` 是否只選近四季自由現金流為正、`$31`／`$32` 換股當天本益比與股價
/// 淨值比上限（倍，`NULL` 為不篩）、`$33` 大盤估值濾網（市場本益比中位數上限，`NULL` 為不濾）、`$34` 相對
/// 估值濾網（市場本益比中位數在近 5 年的百分位上限，`NULL` 為不濾）、`$35` 千張大戶持股比例變化下限
/// （百分點，`NULL` 為不篩）、`$36` 變化的回看週數、`$37` 單季 EPS 年增率下限、`$38` 近 3 年每年 EPS 年增率
/// 下限、`$39` 創 52 週新高的回看日曆天數、`$40` F 分數下限、`$41` 現金殖利率下限（除權後依配股攤薄每股股利，見 `stock_rights`）、`$42` 近 5 年填息率下限、
/// `$43` 平均填息天數上限、`$44` 連續配息年數下限、
/// `$45` 營收加速月數下限、`$46` 股利成長年數下限（皆 `NULL` 為不篩）、`$47` 是否只選符合 Minervini 趨勢模板、
/// `$48` 400 張以上大戶持股比例變化下限（回看週數同 `$36`）、`$49` 融資餘額變化上限、`$50` PEG 上限、`$51` 年化
/// 波動度上限、`$52` beta 上限、`$53` 年線乖離率上限、`$54` 市值下限（億元）、`$55` 連續獲利年數下限、`$56` 股價淨值比
/// 近 5 年百分位上限、`$57` 近四季研發費用率下限、`$58` 本益比 × 股價淨值比上限、`$59` 流動比率下限、`$60` 年度
/// ROE 連續達標年數下限、`$61` 年度 ROE 門檻（%）、`$62` PSR（市值 ÷ 近 12 個月營收）上限、`$63` 近 3 年平均
/// 稅後淨利率下限（%）（皆 `NULL` 為不篩）；籌碼版另有 `$64`／`$65`。
///
/// - `days`：有相對強度的交易日（往前多讀 400 個日曆天，讓第一期也能回看訊號；往後多讀 400 個日曆天，
///   計算最後幾期是否在迄日（`$2`）前完成出場）。由 `day_scan` 沿主鍵 `(date, stock_symbol)` 逐日跳到下一個
///   日期（loose index scan），不必為了取不重複日期掃過整張 300 多萬列的表（正式庫約 190 → 數 ms）。
/// - `rebal`：起日之後先跳過 `$14` 個交易日、再每隔 `$4` 個交易日的換股日；`window_start` 是
///   含當天往前第 `$4` 個交易日，訊號條件看 `window_start`～換股日；`liquidity_start` 是含當天往前
///   第 20 個交易日（之前不足 20 個交易日時取最早一天），流動性看 `liquidity_start`～換股日的平均
///   成交金額；`exit_date` 為換股日收盤買進後持有 `$4` 個交易日的出場日（期末收盤賣出）。
/// - `bench`：同一天同市場全部母體股票的平均報酬；`exit_date > $2` 或不足持有天數時視為未完成
///   （`pending = true`），報酬欄位與 0050 皆為 `NULL`，不偷看迄日之後的行情；`samples` 為 0 代表
///   還沒滿持有天數，不列入完整期數，只有最後一個換股日例外：以 `pending` 標記列出，當作策略目前的
///   持股（`elapsed_days` 為換股日之後到迄日經過的交易日數）。
/// - `rebal` 另算 `revenue_ord`：換股日當天已公布的最新營收月份（年 × 12 + 月）。每月營收最晚次月 10 日
///   公布，次月 11 日起才使用，即換股日往前 10 天所在月份的前一個月。
/// - `revenue_asof`（`filtered` 的 `rv`）：每檔每個營收月份的營收、年增率、連續年增與營收加速月數（最多看 12 個月）、
///   近 3 月年增率（算法同 `/stocks/screen`）與近 12 個月營收合計（月份須相連、合計 > 0，否則 NULL），展開成之後 2
///   個月內（下一筆月營收出現前）的每個 `target` 月份，`filtered` 以換股日的 `revenue_ord` 等值對上，即換股日已公布的
///   最新一月，早於 `revenue_ord` 超過 2 個月視為沒有資料。以視窗函式一次算完（起日前兩年起的月份），不要改回
///   逐期逐檔查 12 個月（正式庫 2019 起單次 3.5 → 1.8 秒）。只在有設月營收或 PSR 條件時才算。
/// - `filtered` 的 `fs`：已公布的最近一季財報，以法定期限的隔天起才使用（Q1 5/16、Q2 8/15、Q3 11/15、Q4 隔年
///   4/1），距換股日超過 3 季不用。只在有設對應門檻時才查。
/// - `free_cash_flow`（`filtered` 的 `cf`）：每檔每季的近四季 Yahoo 單季自由現金流合計（四季相連且都有資料，否則
///   NULL），展開成之後 2 季內（下一季出現前）的每個 `target` 季，以換股日已過法定期限的最近一季（`pq`）對上，距
///   換股日超過 3 季不用（逐期逐檔查改成一次算完，正式庫 2019 起單次 3.5 → 1.8 秒）；只在 `$30` 時才算。
/// - `holder_weeks`／`holder_rebal`：只在設 `$35` 或 `$48` 時才算。`holder_weeks` 是 `holder_distribution` 的全部資料週
///   依日期編號；`holder_rebal` 為每個換股日取日期早於換股日的最近一週（集保週五的資料週六才公布，換股
///   當天還看不到），以及它往前第 `$36` 週。最近一週距換股日超過 14 天時該期沒有大戶資料。`filtered` 以
///   兩週的 `holder_distribution` 千張比例相減，任一週沒有該股資料就不會通過。`holder_rebal` 固定
///   `MATERIALIZED`、`filtered` 的比較包 `COALESCE(…, FALSE)`：否則嚴格比較會讓 LEFT JOIN 降成 INNER
///   JOIN，planner 把估成 1 列的 `holder_rebal` 放外層，整條 universe 管線依換股期數重跑（正式庫單次
///   8 秒、偏移掃描逾時）。
/// - `revenue_records`：每檔每個月的營收是否高於之前所有月份（之前至少 12 個月），以視窗函式一次算完全表，
///   `filtered` 以 `rv` 的最新一月（已公布）對上；只在 `$28` 時才算（逐期逐檔掃歷史要多 5 秒以上）。
/// - `dividend_growth`：每檔每個除息年度的股利成長年數（年度現金股利合計不低於前一年、年度相連，往回數到最近
///   一次減少或中斷為止），以視窗函式一次算完全表；`filtered` 以換股年的前一年對上（換股年本身還沒過完，不算），
///   前一年沒有配息就沒有資料、不會通過。只在設 `$46` 時才算（逐期逐檔重算會讓偏移掃描超過 30 秒上限）。
/// - `magic_inputs`：神奇公式（Greenblatt）的輸入，每檔每季一列（`ord` = 年 × 4 + 季）：截至該季的近四季
///   Yahoo 單季營業利益合計（EBIT，四季須相連）、資本（max(流動資產 − 現金 −（流動負債 − 短期借款 − 應付短期
///   票券 − 一年內到期長期負債）, 0) + 不動產廠房設備）、淨負債（上述有息負債 + 長期負債 − 現金）與股數（股本
///   ÷ 10 × 面額倍數；面額倍數 = 目前發行股數 ÷（最新一季股本 × 100），≥ 1.9 才四捨五入採用（面額 5、2.5、1
///   元等），否則視為 1，假設面額不變）。流動資產或流動負債為 0（金融業不分流動與非流動）的季沒有資料。只在 `$16` 為
///   `magic_formula` 時才算（只算起日前兩年以後的季度）；`filtered` 以換股日已過法定期限的最近一季（Q1 5/16、Q2 8/15、Q3 11/15、Q4 隔年
///   4/1，所有股票同一季）對上，算出盈餘殖利率（EBIT ÷（換股日收盤 × 股數 + 淨負債））與資本報酬率
///   （EBIT ÷ 資本），企業價值或資本 ≤ 0 時為 NULL。
/// - `eps_growth`：每檔每季（`ord` 同上）截至該季的近四季 Yahoo 單季 EPS 合計對前四季合計的成長率（%），須 8 季
///   相連、前四季合計 > 0。只在設 `$50` 或依 `peg` 排序時才算（起日前三年以後的季度）；`filtered` 以同一個已公布
///   的季（`pq`）對上，PEG = 換股當天官方本益比 ÷ 成長率，虧損（本益比為 0）或成長率不在 0～100%（超過 100% 多為低基期轉盈，PEG
///   失真）時為 NULL。
/// - `share_counts`：每檔每季（`ord` 同上）的股數（千股）= Yahoo 單季股本 ÷ 10 × 面額倍數（算法同 `magic_inputs`）。
///   只在設 `$54` 或 `$62` 時才算（起日前一年以後的季度）；`filtered` 以同一個已公布的季（`pq`）對上，沒有該季時改用
///   目前發行股數，市值（`mc`）= 換股當天收盤 × 股數。
/// - `profit_streak`：每檔每個年度的連續獲利年數（年度 EPS > 0、年度相連，往回數到最近一次虧損或中斷為止），以
///   視窗函式一次算完全表；`filtered` 以 `pq` 那一季所在的年度報告（換股日 4/1 起為前一年，之前為前兩年）對上，
///   該年度沒有資料就不會通過。只在設 `$55` 時才算。
/// - `roe_streak`：每檔每個年度的年度 ROE 連續達標年數（年度 ROE 不低於 `$61`、年度相連，往回數到最近一次
///   未達標或中斷為止），算法與對上的年度同 `profit_streak`。只在設 `$61` 時才算。
/// - 肯尼斯費雪：PSR = 市值（`mc`）÷ 近 12 個月營收（`revenue_asof`），`$62` 為上限；`nm`：換股當天已公布（隔年 4/1 起）最近 3 個 Yahoo 年度損益表的稅後淨利率平均（年度須相連、
///   營收 > 0，最新年度落後換股年 1～2 年），`$63` 為下限。兩者只在有設門檻時才查。
/// - `filtered` 的 `ym`：已公布的最近一季 Yahoo 單季損益表（公布日規則同 `fs`）的毛利率、營業利益率，
///   以及毛利率、營業利益率、稅後淨利率是否都高於去年同一季（三率三升）；`bs`：同樣規則的最近一季
///   資產負債表負債比。同樣只在有設門檻時才查。
/// - `filtered` 的 `qv`：換股當天日線的官方本益比與股價淨值比（收盤後公布，與收盤買進同一時點），只在
///   有設 `$31`／`$32` 或依兩者排序時才查；值為 0 代表虧損或沒有資料，轉成 NULL（有設門檻時不會通過、
///   排序時排最後）。
/// - `filtered`／`valued`：符合流動性以外條件的股票；有設流動性門檻、依成交金額排序或依成交金額
///   加權時，才取這些股票 `liquidity_start`～換股日的平均成交金額（`trade_value`）。這個值與融資餘額變化（`$49`）
///   由收盤預先算好在 `daily_screen_factor`（`sf`），沒有那一列（還沒回補）時才當場逐檔計算，兩者結果相同；
///   當場計算時全市場約 16 萬列各要 3 秒，20 個換股日偏移會超過 30 秒上限（正式庫 2019 起「融資減少 + 成交 5000 萬」
///   單次 5.6 → 1.3 秒、「淨值比分位 + 成交 5000 萬」6.0 → 2.2 秒）。
/// - `picks`／`candidates`：再通過流動性門檻的股票依 `$16` 排序（`rs_score` 為相對強度，其餘為
///   成交金額或法人連續買超天數，本益比與股價淨值比由低到高；`magic_formula` 為同一換股日兩者都有資料的股票
///   中盈餘殖利率名次 + 資本報酬率名次由小到大，`peg` 為 PEG 由低到高，`low_volatility` 為年化波動度由低到高，
///   `bias240` 為年線乖離率由低到高（跌得最深的排前面），`pb_percentile` 為股價淨值比近 5 年百分位由低到高，
///   `rd_ratio` 為近四季研發費用率由高到低，`pe_pb_product` 為本益比 × 股價淨值比由低到高，
///   沒有資料的排最後；同值再依相對強度分數與名次 `rs_rank`）的前 `$5` 檔與各自的報酬、產業編號、平均成交
///   金額；實際持股由 [`select_holdings`] 依上一期持股、`keep_rank` 與 `max_per_industry` 決定。
/// - `holdable`：相對強度不低於 `$12` 的母體股票，供上一期持股判斷能否續抱（不看其他選股條件）。
///   不查平均成交金額：這份名單動輒數萬列，實際續抱的只有每期幾檔，改由 [`HOLD_TRADE_VALUES_SQL`] 在
///   選定持股後補查（正式庫最佳組合約省 0.8 秒）。回傳列另附 `liquidity_start` 供補查使用。
/// - `taiex`：加權指數收盤是否不低於含當天往前 `$11` 個交易日的平均；低於時 `market_ok` 為
///   false，這期空手。
/// - `breadth`：同市場站上 60 日均線的股票比例（`daily_stock_price_stats`）是否不低於 `$13`%；
///   低於時同樣空手。換股日沒有統計列視為通過（與加權指數缺資料相同）。
/// - `valuation_level`：同市場（`$3`）換股日的本益比中位數（`daily_market_valuation`）是否不高於 `$33`，
///   且在換股日之前近 5 年（不含當天）的每日中位數中，低於當天值的比例未達 `$34`%；任一不符時同樣空手。
///   百分位只用換股日以前的資料，不會偷看之後的行情；換股日沒有估值列、或之前不足 250 個交易日時視為通過。
/// - `etf_return`：同一天買進 [`ETF_BENCHMARK`] 持有同樣天數的還原報酬，作為實際買得到的大盤基準。
///
/// 成交價模型（`$entry`／`$exit`／`$ret`／`$price_ctes`／`$price_joins`／`$etf_ret`／`$etf_joins`）：
/// 收盤版 `entry_date` 就是換股日，報酬取換股日的同天期還原報酬；次日開盤版 `entry_date` 為次一交易日、
/// `exit_date` 再晚一天，報酬取 `entry_date` 起的同天期收盤報酬，再乘上出場日與進場日各自的
/// 開盤價／收盤價比（同一天的還原因子相消，不需另查還原價），把收盤到收盤換成開盤到開盤；
/// 開盤或收盤價缺漏時比值取 1（沿用收盤）。選股條件仍只看換股日當天與之前的資料。
///
/// 次日開盤版的開盤價由 `rebal_quotes` 依日期一次讀出全部進出場日的日線（`"Date"` 索引），
/// `universe` 再以 hash join 對上；不要改回逐檔 `JOIN "DailyQuotes"`：CTE 的列數估計只有 1，規劃器會
/// 對每期全市場逐檔查兩次索引（最佳組合 2019 起 32 萬次、約 160 萬個 buffer），正式庫 2.5 → 1.8 秒。
macro_rules! backtest_sql {
    ($with:literal, $chip_join:literal, $chip_filter:literal, $chip_columns:literal,
     $entry:expr, $exit:expr, $ret:expr, $price_ctes:expr, $price_joins:expr, $etf_ret:expr,
     $etf_joins:expr) => {
        concat!(
            $with,
            r#"
day_scan AS (
    SELECT MIN(date) AS date FROM daily_relative_strength WHERE date >= $1::date - 400
    UNION ALL
    SELECT (SELECT MIN(r.date) FROM daily_relative_strength r WHERE r.date > s.date)
    FROM day_scan s
    WHERE s.date <= $2::date + 400
),
days AS (
    SELECT date FROM day_scan WHERE date <= $2::date + 400
),
windowed AS (
    SELECT date,
           LAG(date, $4::int - 1, date) OVER (ORDER BY date) AS window_start,
           COALESCE(LAG(date, 19) OVER (ORDER BY date), MIN(date) OVER (ORDER BY date))
               AS liquidity_start,
           "#,
            $entry,
            r#" AS entry_date,
           "#,
            $exit,
            r#" AS exit_date
    FROM days
),
rebal AS (
    SELECT date, window_start, liquidity_start, entry_date, exit_date,
           EXTRACT(YEAR FROM date - 10)::int * 12 + EXTRACT(MONTH FROM date - 10)::int - 1
               AS revenue_ord
    FROM (
        SELECT date, window_start, liquidity_start, entry_date, exit_date, ROW_NUMBER() OVER (ORDER BY date) - 1 AS i
        FROM windowed
        WHERE date >= $1 AND date <= $2
    ) AS numbered
    WHERE i >= $14::int AND (i - $14::int) % $4::int = 0
),
holder_weeks AS (
    SELECT "date", ROW_NUMBER() OVER (ORDER BY "date") AS wk
    FROM (
        SELECT DISTINCT "date" FROM holder_distribution
        WHERE $35::float8 IS NOT NULL OR $48::float8 IS NOT NULL
    ) AS weeks
),
holder_rebal AS MATERIALIZED (
    SELECT rb.date, cw."date" AS cur_week, bw."date" AS base_week
    FROM rebal rb
    CROSS JOIN LATERAL (
        SELECT "date", wk FROM holder_weeks WHERE "date" < rb.date ORDER BY "date" DESC LIMIT 1
    ) cw
    JOIN holder_weeks bw ON bw.wk = cw.wk - $36::int
    WHERE cw."date" >= rb.date - 14
),
revenue_records AS (
    SELECT "SecurityCode" AS stock_symbol, "Date" AS month,
           COUNT(*) OVER prior >= 12 AND "Monthly" > MAX("Monthly") OVER prior AS is_record
    FROM "Revenue"
    WHERE $28::bool
    WINDOW prior AS (
        PARTITION BY "SecurityCode" ORDER BY "Date" ROWS BETWEEN UNBOUNDED PRECEDING AND 1 PRECEDING
    )
),
stock_rights AS MATERIALIZED (
    -- 每檔的配股除權日與股票股利（元，面額 10 元；同一天的年度與季別列重複時取最大值），只有殖利率條件用到：
    -- 除權日（含）以後股數變成 1 + 股票股利 ÷ 10 倍，之前每股配的現金股利要同比例攤薄。聚成陣列讓主查詢用
    -- 一般的 join 接上，不必每檔每期每筆除息各查一次。
    SELECT stock_symbol, array_agg(ex_rights) AS ex_rights, array_agg(stock_dividend) AS stock_dividends
    FROM (
        SELECT security_code AS stock_symbol, "ex-dividend_date2"::date AS ex_rights,
               MAX(stock_dividend)::float8 AS stock_dividend
        FROM dividend
        WHERE $41::float8 IS NOT NULL AND stock_dividend > 0
          AND pg_input_is_valid("ex-dividend_date2", 'date')
        GROUP BY 1, 2
    ) r
    GROUP BY stock_symbol
),
dividend_growth AS MATERIALIZED (
    SELECT stock_symbol, yr,
           yr - MAX(yr) FILTER (WHERE NOT grew) OVER (PARTITION BY stock_symbol ORDER BY yr) AS growth_years
    FROM (
        SELECT stock_symbol, yr,
               COALESCE(LAG(yr) OVER w = yr - 1 AND cash >= LAG(cash) OVER w, FALSE) AS grew
        FROM (
            SELECT stock_symbol, EXTRACT(YEAR FROM ex_date)::int AS yr, SUM(cash_dividend) AS cash
            FROM dividend_fill_event
            WHERE $46::int IS NOT NULL
            GROUP BY 1, 2
        ) AS yearly
        WINDOW w AS (PARTITION BY stock_symbol ORDER BY yr)
    ) AS flagged
),
share_counts AS MATERIALIZED (
    SELECT b.stock_symbol, b.fiscal_year * 4 + SUBSTRING(b.quarter FROM 2)::int AS ord,
           b.share_capital::float8 / 10
               * CASE WHEN pf.par_ratio >= 1.9 THEN ROUND(pf.par_ratio)::float8 ELSE 1 END AS shares
    FROM balance_sheet b
    LEFT JOIN (
        SELECT DISTINCT ON (l.stock_symbol) l.stock_symbol,
               s.issued_share / (l.share_capital * 100.0) AS par_ratio
        FROM stocks s
        JOIN balance_sheet l
          ON l.source = 'yahoo' AND l.stock_symbol = s.stock_symbol AND l.period_type = 'single'
        WHERE ($54::float8 IS NOT NULL OR $62::float8 IS NOT NULL) AND s.issued_share > 0 AND l.share_capital > 0
        ORDER BY l.stock_symbol, l.fiscal_year DESC, l.quarter DESC
    ) pf ON pf.stock_symbol = b.stock_symbol
    WHERE ($54::float8 IS NOT NULL OR $62::float8 IS NOT NULL)
      AND b.source = 'yahoo'
      AND b.period_type = 'single'
      AND b.share_capital > 0
      AND b.fiscal_year >= EXTRACT(YEAR FROM $1::date)::int - 1
),
revenue_asof AS MATERIALIZED (
    SELECT m.stock_symbol, m.ord + t.k AS target, m.month AS latest_month, m.monthly AS monthly_revenue,
           m.yoy AS revenue_yoy, m.yoy_3m AS revenue_yoy_3m, m.ttm AS revenue_ttm,
           m.yoy_streak AS revenue_yoy_streak, m.accel_months AS revenue_accel_months
    FROM (
        SELECT stock_symbol, ord, month, monthly, yoy, yoy_3m, ttm, next_ord,
               LEAST(ord - MAX(yoy_break) OVER history, 12) AS yoy_streak,
               -- 第 12 個月沒有更早的月份可比，最多 11。
               LEAST(ord - MAX(accel_break) OVER history, 11) AS accel_months
        FROM (
            SELECT stock_symbol, ord, month, monthly, yoy, LEAD(ord) OVER by_month AS next_ord,
                   -- 沒有年增的月份從自己斷開（0 個月）；與前一筆月份不相連時從前一月斷開（重新從 1 起算）。
                   CASE WHEN yoy <= 0 THEN ord
                        WHEN COALESCE(LAG(ord) OVER by_month <> ord - 1, TRUE) THEN ord - 1
                   END AS yoy_break,
                   CASE WHEN COALESCE(
                            yoy <= LAG(yoy) OVER by_month OR LAG(ord) OVER by_month <> ord - 1, TRUE)
                       THEN ord END AS accel_break,
                   CASE WHEN COUNT(*) OVER w3 = 3 AND ord - MIN(ord) OVER w3 = 2 AND SUM(last_year) OVER w3 > 0
                       THEN (SUM(monthly) OVER w3 / SUM(last_year) OVER w3 - 1) * 100 END AS yoy_3m,
                   CASE WHEN COUNT(*) OVER w12 = 12 AND ord - MIN(ord) OVER w12 = 11 AND SUM(monthly) OVER w12 > 0
                       THEN (SUM(monthly) OVER w12)::float8 END AS ttm
            FROM (
                SELECT "SecurityCode" AS stock_symbol, "Date" AS month,
                       ("Date" / 100)::int * 12 + ("Date" % 100)::int AS ord,
                       "Monthly" AS monthly, "LastYearThisMonth" AS last_year,
                       "ComparedWithLastYearSameMonth" AS yoy
                FROM "Revenue"
                WHERE ($19::float8 IS NOT NULL OR $20::smallint IS NOT NULL OR $21::float8 IS NOT NULL
                       OR $16::text = 'revenue_yoy' OR $28::bool OR $29::float8 IS NOT NULL
                       OR $45::smallint IS NOT NULL OR $62::float8 IS NOT NULL)
                  AND "Date" >= (EXTRACT(YEAR FROM $1::date)::int - 2) * 100
            ) AS monthly_rows
            WINDOW by_month AS (PARTITION BY stock_symbol ORDER BY ord),
                   w3 AS (by_month ROWS BETWEEN 2 PRECEDING AND CURRENT ROW),
                   w12 AS (by_month ROWS BETWEEN 11 PRECEDING AND CURRENT ROW)
        ) AS flagged
        WINDOW history AS (PARTITION BY stock_symbol ORDER BY ord)
    ) AS m
    -- 這一月是之後 2 個月內（下一筆月營收出現前）換股看得到的最新一月。不要改用 generate_series：非常數參數估成每列
    -- 1,000 列，planner 會改用 nested loop 逐列掃整個 CTE（正式庫 15 秒）。
    CROSS JOIN (VALUES (0), (1), (2)) AS t(k)
    WHERE m.ord + t.k < COALESCE(m.next_ord, m.ord + 3)
),
free_cash_flow AS MATERIALIZED (
    SELECT m.stock_symbol, m.ord, m.ord + t.k AS target, m.ttm AS free_cash_flow_ttm
    FROM (
        SELECT stock_symbol, ord, LEAD(ord) OVER (PARTITION BY stock_symbol ORDER BY ord) AS next_ord,
               CASE WHEN COUNT(free_cash_flow) OVER w = 4 THEN SUM(free_cash_flow) OVER w END AS ttm
        FROM (
            SELECT stock_symbol, fiscal_year * 4 + SUBSTRING(quarter FROM 2)::int AS ord, free_cash_flow
            FROM cash_flow_statement
            WHERE $30::bool AND source = 'yahoo' AND period_type = 'single'
              AND fiscal_year >= EXTRACT(YEAR FROM $1::date)::int - 2
        ) AS quarterly
        WINDOW w AS (PARTITION BY stock_symbol ORDER BY ord RANGE BETWEEN 3 PRECEDING AND CURRENT ROW)
    ) AS m
    -- 這一季是之後 2 季內（下一季出現前）換股看得到的最新一季。
    CROSS JOIN (VALUES (0), (1), (2)) AS t(k)
    WHERE m.ord + t.k < COALESCE(m.next_ord, m.ord + 3)
),
profit_streak AS MATERIALIZED (
    SELECT stock_symbol, yr, yr - MAX(break_year) OVER (PARTITION BY stock_symbol ORDER BY yr) AS profit_years
    FROM (
        -- 虧損的年度從自己斷開（0 年）；與前一筆年度不相連時從前一年斷開（重新從 1 年起算）。
        SELECT security_code AS stock_symbol, year::int AS yr,
               CASE WHEN earnings_per_share <= 0 THEN year::int
                    WHEN COALESCE(LAG(year) OVER w <> year - 1, TRUE) THEN year::int - 1
               END AS break_year
        FROM financial_statement
        WHERE $55::int IS NOT NULL AND quarter = '' AND year > 0
        WINDOW w AS (PARTITION BY security_code ORDER BY year)
    ) AS flagged
),
roe_streak AS MATERIALIZED (
    SELECT stock_symbol, yr, yr - MAX(break_year) OVER (PARTITION BY stock_symbol ORDER BY yr) AS roe_years
    FROM (
        -- 未達門檻的年度從自己斷開（0 年）；與前一筆年度不相連時從前一年斷開（重新從 1 年起算）。
        SELECT security_code AS stock_symbol, year::int AS yr,
               CASE WHEN return_on_equity::float8 < $61::float8 THEN year::int
                    WHEN COALESCE(LAG(year) OVER w <> year - 1, TRUE) THEN year::int - 1
               END AS break_year
        FROM financial_statement
        WHERE $61::float8 IS NOT NULL AND quarter = '' AND year > 0
        WINDOW w AS (PARTITION BY security_code ORDER BY year)
    ) AS flagged
),
magic_inputs AS MATERIALIZED (
    SELECT e.stock_symbol, e.ord, e.ebit_ttm::float8 AS ebit_ttm,
           (GREATEST(
                (b.current_assets - COALESCE(b.cash_and_equivalents, 0))
                - (b.current_liabilities - COALESCE(b.short_term_debt, 0)
                   - COALESCE(b.short_term_bills_payable, 0)
                   - COALESCE(b.current_portion_of_long_term_liabilities, 0)),
                0) + b.property_plant_equipment)::float8 AS capital,
           (COALESCE(b.short_term_debt, 0) + COALESCE(b.short_term_bills_payable, 0)
            + COALESCE(b.current_portion_of_long_term_liabilities, 0) + COALESCE(b.long_term_liabilities, 0)
            - COALESCE(b.cash_and_equivalents, 0))::float8 AS net_debt,
           b.share_capital::float8 / 10
               * CASE WHEN pf.par_ratio >= 1.9 THEN ROUND(pf.par_ratio)::float8 ELSE 1 END AS shares
    FROM (
        SELECT stock_symbol, fiscal_year, quarter, fiscal_year * 4 + SUBSTRING(quarter FROM 2)::int AS ord,
               SUM(operating_profit) OVER w AS ebit_ttm, COUNT(operating_profit) OVER w AS quarters
        FROM income_statement
        WHERE $16::text = 'magic_formula' AND source = 'yahoo' AND period_type = 'single'
          AND fiscal_year >= EXTRACT(YEAR FROM $1::date)::int - 2
        WINDOW w AS (
            PARTITION BY stock_symbol ORDER BY fiscal_year * 4 + SUBSTRING(quarter FROM 2)::int
            RANGE BETWEEN 3 PRECEDING AND CURRENT ROW
        )
    ) e
    JOIN balance_sheet b
      ON b.source = 'yahoo'
     AND b.stock_symbol = e.stock_symbol
     AND b.period_type = 'single'
     AND b.fiscal_year = e.fiscal_year
     AND b.quarter = e.quarter
    LEFT JOIN (
        SELECT DISTINCT ON (l.stock_symbol) l.stock_symbol,
               s.issued_share / (l.share_capital * 100.0) AS par_ratio
        FROM stocks s
        JOIN balance_sheet l
          ON l.source = 'yahoo' AND l.stock_symbol = s.stock_symbol AND l.period_type = 'single'
        WHERE $16::text = 'magic_formula' AND s.issued_share > 0 AND l.share_capital > 0
        ORDER BY l.stock_symbol, l.fiscal_year DESC, l.quarter DESC
    ) pf ON pf.stock_symbol = e.stock_symbol
    WHERE e.quarters = 4
      AND b.current_assets > 0
      AND b.current_liabilities > 0
      AND b.property_plant_equipment IS NOT NULL
      AND b.share_capital > 0
),
eps_growth AS MATERIALIZED (
    SELECT stock_symbol, ord,
           CASE WHEN quarters = 8 AND prev_ttm > 0 THEN ((ttm / prev_ttm - 1) * 100)::float8 END AS growth
    FROM (
        SELECT stock_symbol, fiscal_year * 4 + SUBSTRING(quarter FROM 2)::int AS ord,
               SUM(eps) OVER recent AS ttm,
               SUM(eps) OVER previous AS prev_ttm,
               COUNT(eps) OVER eight AS quarters
        FROM income_statement
        WHERE ($50::float8 IS NOT NULL OR $16::text = 'peg')
          AND source = 'yahoo'
          AND period_type = 'single'
          AND fiscal_year >= EXTRACT(YEAR FROM $1::date)::int - 3
        WINDOW by_quarter AS (
                   PARTITION BY stock_symbol ORDER BY fiscal_year * 4 + SUBSTRING(quarter FROM 2)::int
               ),
               recent AS (by_quarter RANGE BETWEEN 3 PRECEDING AND CURRENT ROW),
               previous AS (by_quarter RANGE BETWEEN 7 PRECEDING AND 4 PRECEDING),
               eight AS (by_quarter RANGE BETWEEN 7 PRECEDING AND CURRENT ROW)
    ) AS rolling
),"#,
            $price_ctes,
            r#"
universe AS (
    SELECT rb.date, rb.window_start, rb.liquidity_start, rb.revenue_ord, rb.entry_date, rb.exit_date, rs.stock_symbol, rs.rs_score,
           rs.rank AS rs_rank,
           s.stock_industry_id,
           CASE
               WHEN rb.exit_date IS NOT NULL AND rb.exit_date <= $2 THEN
                   "#,
            $ret,
            r#"
               ELSE NULL
           END AS ret
    FROM rebal rb
    JOIN daily_relative_strength rs ON rs.date = rb.date
    JOIN stocks s ON s.stock_symbol = rs.stock_symbol
    LEFT JOIN daily_forward_return f ON f.date = rb.entry_date AND f.stock_symbol = rs.stock_symbol"#,
            $price_joins,
            r#"
    WHERE ($3 = 0 OR s.stock_exchange_market_id = $3)
),
bench AS (
    SELECT date, entry_date, exit_date, AVG(ret)::float8 AS avg_ret, COUNT(ret) AS samples
    FROM universe
    GROUP BY date, entry_date, exit_date
),
"#,
            filtered_cte!($chip_columns, $chip_join, $chip_filter),
            r#"
,
-- 成交金額同時用於排序與權重；明確物化，避免內聯後相同的 20 日查詢被執行兩次。
valued AS MATERIALIZED (
    SELECT f.*,
           CASE WHEN $15::int8 IS NOT NULL OR $16::text = 'trade_value' OR $17::text <> 'equal' THEN COALESCE(f.stored_trade_value, (
               SELECT AVG(q."TradeValue")::float8 FROM "DailyQuotes" q
               WHERE q.stock_symbol = f.stock_symbol
                 AND q."Date" BETWEEN f.liquidity_start AND f.date
           )) END AS trade_value
    FROM filtered f
),
picks AS (
    SELECT date, stock_symbol, ret, stock_industry_id, trade_value,
           ROW_NUMBER() OVER (
               PARTITION BY date
               ORDER BY CASE $16::text
                            WHEN 'trade_value' THEN trade_value
                            WHEN 'foreign_streak' THEN foreign_buy
                            WHEN 'trust_streak' THEN trust_buy
                            WHEN 'revenue_yoy' THEN revenue_yoy
                            WHEN 'operating_margin' THEN operating_margin
                            WHEN 'pe_ratio' THEN -pe
                            WHEN 'pb_ratio' THEN -pb
                            WHEN 'magic_formula' THEN -magic_rank::float8
                            WHEN 'peg' THEN -peg
                            WHEN 'low_volatility' THEN -volatility
                            WHEN 'bias240' THEN -bias240
                            WHEN 'pb_percentile' THEN -pb_percentile
                            WHEN 'rd_ratio' THEN rd_ratio
                            WHEN 'pe_pb_product' THEN -pe_pb_product
                        END DESC NULLS LAST,
                        "#, rs_rank_order!(), r#"
           ) AS pick_rank
    FROM (
        -- 神奇公式名次只在依它排序時才算，並且只在通過流動性門檻、兩個比率都有資料的股票之間排。
        SELECT v.*,
               CASE WHEN $16::text = 'magic_formula'
                     AND v.earnings_yield IS NOT NULL AND v.return_on_capital IS NOT NULL THEN
                   RANK() OVER (PARTITION BY v.date, v.earnings_yield IS NULL OR v.return_on_capital IS NULL
                                ORDER BY v.earnings_yield DESC)
                   + RANK() OVER (PARTITION BY v.date, v.earnings_yield IS NULL OR v.return_on_capital IS NULL
                                  ORDER BY v.return_on_capital DESC)
               END AS magic_rank
        FROM valued v
        WHERE $15::int8 IS NULL OR v.trade_value >= $15
    ) ranked
),
candidates AS (
    SELECT date,
           array_agg(stock_symbol::text ORDER BY pick_rank) AS symbols,
           array_agg(ret::float8 ORDER BY pick_rank) AS returns,
           array_agg(stock_industry_id::int4 ORDER BY pick_rank) AS industries,
           array_agg(trade_value ORDER BY pick_rank) AS trade_values
    FROM picks
    WHERE pick_rank <= $5
    GROUP BY date
),
holdable AS (
    SELECT date,
           array_agg(stock_symbol::text ORDER BY "#, rs_rank_order!(), r#") AS symbols,
           array_agg(ret::float8 ORDER BY "#, rs_rank_order!(), r#") AS returns,
           array_agg(stock_industry_id::int4 ORDER BY "#, rs_rank_order!(), r#") AS industries,
           array_agg(trade_value ORDER BY "#, rs_rank_order!(), r#") AS trade_values
    FROM (
        SELECT u.date, u.stock_symbol, u.rs_score, u.rs_rank, u.ret, u.stock_industry_id,
               NULL::float8 AS trade_value
        FROM universe u
        WHERE $12::smallint IS NOT NULL AND u.rs_score >= $12
    ) AS held
    GROUP BY date
),
taiex AS (
    SELECT "date",
           "index" >= AVG("index") OVER (
               ORDER BY "date"
               ROWS BETWEEN (COALESCE($11::int, 1) - 1) PRECEDING AND CURRENT ROW
           ) AS above
    FROM "index"
    WHERE category = 'TAIEX' AND "date" BETWEEN $1::date - 400 AND $2
),
breadth AS (
    SELECT date,
           above_60_day_moving_average * 100
               >= $13::int * NULLIF(above_60_day_moving_average + below_60_day_moving_average, 0) AS above
    FROM daily_stock_price_stats
    WHERE stock_exchange_market_id = $3 AND date BETWEEN $1 AND $2
),
valuation_level AS (
    SELECT cur.date,
           ($33::float8 IS NULL OR cur.median_pe::float8 <= $33::float8)
               AND ($34::int IS NULL OR h.samples < 250 OR h.below * 100 < $34::int * h.samples) AS cheap
    FROM daily_market_valuation cur
    CROSS JOIN LATERAL (
        SELECT COUNT(*) AS samples, COUNT(*) FILTER (WHERE p.median_pe < cur.median_pe) AS below
        FROM daily_market_valuation p
        WHERE $34::int IS NOT NULL
          AND p.stock_exchange_market_id = cur.stock_exchange_market_id
          AND p.date < cur.date AND p.date >= cur.date - INTERVAL '5 years'
    ) h
    WHERE ($33::float8 IS NOT NULL OR $34::int IS NOT NULL)
      AND cur.stock_exchange_market_id = $3 AND cur.date IN (SELECT date FROM rebal)
)
SELECT b.date, b.entry_date,
       b.exit_date,
       lr.liquidity_start,
       (b.exit_date IS NULL OR b.exit_date > $2 OR b.samples = 0) AS pending,
       (SELECT COUNT(*) FROM days d WHERE d.date > b.date AND d.date <= $2)::int8 AS elapsed_days,
       ($11::int IS NULL OR t.above IS NOT FALSE)
           AND ($13::int IS NULL OR br.above IS NOT FALSE)
           AND (($33::float8 IS NULL AND $34::int IS NULL) OR vl.cheap IS NOT FALSE) AS market_ok,
       b.avg_ret AS benchmark_return,
       CASE
           WHEN b.exit_date IS NOT NULL AND b.exit_date <= $2 THEN
               ("#,
            $etf_ret,
            r#")::float8
           ELSE NULL
       END AS etf_return,
       COALESCE(c.symbols, ARRAY[]::text[]) AS candidates,
       COALESCE(c.returns, ARRAY[]::float8[]) AS candidate_returns,
       COALESCE(c.industries, ARRAY[]::int4[]) AS candidate_industries,
       COALESCE(c.trade_values, ARRAY[]::float8[]) AS candidate_trade_values,
       COALESCE(h.symbols, ARRAY[]::text[]) AS hold_symbols,
       COALESCE(h.returns, ARRAY[]::float8[]) AS hold_returns,
       COALESCE(h.industries, ARRAY[]::int4[]) AS hold_industries,
       COALESCE(h.trade_values, ARRAY[]::float8[]) AS hold_trade_values
FROM bench b
LEFT JOIN candidates c ON c.date = b.date
LEFT JOIN holdable h ON h.date = b.date
LEFT JOIN daily_forward_return e ON e.date = b.entry_date AND e.stock_symbol = '0050'"#,
            $etf_joins,
            r#"
LEFT JOIN rebal lr ON lr.date = b.date
LEFT JOIN taiex t ON t."date" = b.date
LEFT JOIN breadth br ON br.date = b.date
LEFT JOIN valuation_level vl ON vl.date = b.date
WHERE (b.exit_date IS NOT NULL AND b.exit_date <= $2 AND b.samples > 0) OR b.date = (SELECT MAX(date) FROM rebal)
ORDER BY b.date
"#
        )
    };
}

/// 依成交價模型（`close` 或 `next_open`）展開 [`backtest_sql!`]。
macro_rules! backtest_sql_for {
    (close, $with:literal, $chip_join:literal, $chip_filter:literal, $chip_columns:literal) => {
        backtest_sql!(
            $with,
            $chip_join,
            $chip_filter,
            $chip_columns,
            "date",
            "LEAD(date, $4::int) OVER (ORDER BY date)",
            horizon_return!("f"),
            "",
            "",
            horizon_return!("e"),
            ""
        )
    };
    (next_open, $with:literal, $chip_join:literal, $chip_filter:literal, $chip_columns:literal) => {
        backtest_sql!(
            $with,
            $chip_join,
            $chip_filter,
            $chip_columns,
            "LEAD(date, 1) OVER (ORDER BY date)",
            "LEAD(date, $4::int + 1) OVER (ORDER BY date)",
            open_to_open!("f", "qe", "qx"),
            r#"
rebal_quotes AS MATERIALIZED (
    SELECT q.stock_symbol, q."Date", q."OpeningPrice", q."ClosingPrice"
    FROM "DailyQuotes" q
    WHERE q."Date" IN (SELECT entry_date FROM rebal UNION SELECT exit_date FROM rebal)
),"#,
            "\n    LEFT JOIN rebal_quotes qe ON qe.stock_symbol = rs.stock_symbol AND qe.\"Date\" = rb.entry_date\n    LEFT JOIN rebal_quotes qx ON qx.stock_symbol = rs.stock_symbol AND qx.\"Date\" = rb.exit_date",
            open_to_open!("e", "ee", "ex"),
            "\nLEFT JOIN \"DailyQuotes\" ee ON ee.stock_symbol = '0050' AND ee.\"Date\" = b.entry_date\nLEFT JOIN \"DailyQuotes\" ex ON ex.stock_symbol = '0050' AND ex.\"Date\" = b.exit_date"
        )
    };
}

/// 籌碼版的 CTE 與條件（外資 `$64`、投信 `$65`）。
macro_rules! backtest_with_chip_sql_for {
    ($model:ident) => {
        concat!(
            "\nWITH RECURSIVE",
            chip_streak_ctes!(),
            ",",
            backtest_sql_for!(
                $model,
                "",
                "\n    LEFT JOIN chip c ON c.\"date\" = u.date AND c.stock_symbol = u.stock_symbol",
                "\n      AND ($64::bigint IS NULL OR c.foreign_buy >= $64)\n      AND ($65::bigint IS NULL OR c.trust_buy >= $65)",
                "\n           COALESCE(c.foreign_buy, 0)::float8 AS foreign_buy,\n           COALESCE(c.trust_buy, 0)::float8 AS trust_buy"
            )
        )
    };
}

/// 沒有籌碼條件的回測。
pub(super) const BACKTEST_SQL: &str = backtest_sql_for!(
    close,
    "\nWITH RECURSIVE",
    "",
    "",
    "\n           NULL::float8 AS foreign_buy, NULL::float8 AS trust_buy"
);

/// [`BACKTEST_SQL`] 的次日開盤成交版。
pub(super) const BACKTEST_NEXT_OPEN_SQL: &str = backtest_sql_for!(
    next_open,
    "\nWITH RECURSIVE",
    "",
    "",
    "\n           NULL::float8 AS foreign_buy, NULL::float8 AS trust_buy"
);

/// 有籌碼條件（或依法人連續買超排序）的回測：換股當天外資（`$64`）／投信（`$65`）已連續買超至少
/// N 天，`NULL` 為不篩選；當天沒有籌碼資料的股票連續天數算 0，有設門檻時不會通過。
pub(super) const BACKTEST_WITH_CHIP_SQL: &str = backtest_with_chip_sql_for!(close);

/// [`BACKTEST_WITH_CHIP_SQL`] 的次日開盤成交版。
pub(super) const BACKTEST_WITH_CHIP_NEXT_OPEN_SQL: &str = backtest_with_chip_sql_for!(next_open);
