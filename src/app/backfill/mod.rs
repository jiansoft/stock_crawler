/// 防腐層 (Anti-Corruption Layer)
pub mod acl;
// 回補交易所公告的減資事件（上市全量／上櫃每日累積）
pub mod capital_reduction;
// 上櫃減資歷史缺口的候選收斂（只讀，產出待辦清單）
pub mod capital_reduction_history;
// 籌碼資料入庫（三大法人、融資融券、集保股權分散、董監持股、主力進出）
pub mod chip;
/// 調用 twse API 更新終止上市公司
pub mod delisted_company;
/// 更新股利發送數據
pub mod dividend;
/// 調用 twse API 取得 ETF 並更新股票相關欄位
pub mod etf;
// ETF 專區（淨值、基本資料、持股、績效、快照）
pub mod etf_zone;
// 以官方開盤競價基準重算除權息日的漲跌與漲跌幅
pub mod ex_right_change;
// 採集 Yahoo 三大財務報表（損益表、資產負債表、現金流量表）
pub mod financial_report;
/// 回補財報
pub mod financial_statement;
/// 調用 twse API 取得數據後更新股票相關欄位
pub mod isin;
/// 回補每股淨值為零的股票更新其數據
pub mod net_asset_value_per_share;
// 以證交所、櫃買中心官方值回補日線本益比與股價淨值比
pub mod official_ratio;
/// 回補流程對外部資料來源的需求介面
pub mod port;
/// 外資及陸資投資持股統計
pub mod qualified_foreign_institutional_investor;
/// 調用 twse、tpex API 取得並更新台股收盤報價
pub mod quote;
// 以「代號 × 月份區間」回補歷史日報價（補既有缺口）
pub mod quote_history;
/// 調用 twse API 取得並更新每月營收
pub mod revenue;
/// 查詢 taifex 提供個股權值比重
pub mod stock_weight;
/// 調用 twse API 取得並更新台股加權指數
pub mod taiwan_stock_index;
/// 加權報酬指數（`TAIEX_TR`）的每日更新與歷史回補
pub mod total_return_index;
// Yahoo 個股頁 404 的略過時間：連續兩次才視為下市（H37）
pub(crate) mod yahoo_not_found;

use crate::infra::cache::SHARE;

/// 判斷股票主檔是否為新資料，或關鍵欄位是否有變動。
pub(crate) async fn is_stock_identity_new_or_changed(
    stock_symbol: &str,
    industry_id: i32,
    stock_exchange_market_id: i32,
    name: &str,
) -> bool {
    match SHARE.get_stock(stock_symbol).await {
        // 情況 A：資料庫已存在該股票 (Some)
        Some(stock_db)
            // 檢查關鍵欄位是否有變動：產業 ID、市場 ID 或名稱
            if stock_db.industry_id() != industry_id
                || stock_db.market_id() != stock_exchange_market_id
                || stock_db.name() != name =>
        {
            // 有任一欄位不同，標記為需要更新
            true
        }
        // 情況 B：資料庫完全找不到這檔股票 (None)
        None => true,
        // 情況 C：資料完全一致
        _ => false,
    }
}
