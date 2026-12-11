-- 每日選股因子（條件選股回測用的預先計算值，2026-12-11）。
--
-- 由 stock_crawler 收盤寫入相對強度之後計算，每個有相對強度的股票一列：近 20 個交易日平均成交金額，以及近 20 筆
-- 融資餘額變化。回測每期都要對全市場逐檔算這兩個值（2019 年起約 16 萬列，各要 3 秒），換股日偏移掃描一次跑
-- 20 個偏移會超過 30 秒上限，所以先算好。同一段日期重算時整段替換；收盤時一併重算前幾天，補上晚到的融資資料。
-- 沒有這張表的資料（例如還沒回補）時，回測改為當場計算，結果相同。
CREATE TABLE IF NOT EXISTS daily_screen_factor
(
    date                  DATE                                   NOT NULL, -- 交易日
    stock_symbol          VARCHAR(24)                            NOT NULL, -- 股票代號
    avg_trade_value       DOUBLE PRECISION,                                -- 近 20 個交易日平均成交金額（元）
    margin_change_percent DOUBLE PRECISION,                                -- 近 20 筆融資餘額變化（%）
    created_at            TIMESTAMP WITH TIME ZONE DEFAULT CURRENT_TIMESTAMP NOT NULL,
    PRIMARY KEY (date, stock_symbol)
);

COMMENT ON TABLE daily_screen_factor IS '每日選股因子（條件選股回測用的預先計算值；收盤寫入相對強度後計算）';
COMMENT ON COLUMN daily_screen_factor.date IS '交易日';
COMMENT ON COLUMN daily_screen_factor.stock_symbol IS '股票代號';
COMMENT ON COLUMN daily_screen_factor.avg_trade_value IS '含當天往前 20 個有相對強度的交易日內，日線的平均成交金額（元）；沒有日線為 NULL';
COMMENT ON COLUMN daily_screen_factor.margin_change_percent IS '融資餘額變化（%）：前一日（含）以前 10 天內最近一筆，對同一檔往前第 20 筆；沒有資料或基期為 0 為 NULL';
COMMENT ON COLUMN daily_screen_factor.created_at IS '寫入時間';

-- 只有每天新增與替換最近幾天，比照其他每日表：每新增／變動 2 萬列就 vacuum／analyze。
ALTER TABLE public.daily_screen_factor SET (
    autovacuum_vacuum_insert_threshold = 20000,
    autovacuum_vacuum_insert_scale_factor = 0,
    autovacuum_analyze_threshold = 20000,
    autovacuum_analyze_scale_factor = 0
);
