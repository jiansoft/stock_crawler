/// 上櫃股票減資恢復買賣參考價格
pub mod capital_reduction;
// 三大法人買賣超與融資融券餘額
pub mod chip;
/// 興櫃股票的最新成交行情（公開申購的參考市價）
pub mod emerging_quote;
/// ETF 資訊
pub mod etf;
// 上櫃除權除息預告表
pub mod ex_dividend_announcement;
// 上櫃除權除息計算結果表（已除權息的實際日期、現金股利與配股）
pub mod ex_right_result;
/// 興櫃每股淨值
pub mod net_asset_value_per_share;
/// 上櫃次日漲跌停價（每日收盤行情）。
pub mod price_limit;
/// 台股收盤報價-上櫃
pub(crate) mod quote;
/// 上櫃個股日成交資訊（單一證券的整月日報價）
pub mod stock_day;
/// 上櫃個股日本益比與股價淨值比（peQryDate，可查歷史日期）
pub mod valuation_ratio;

pub const HOST: &str = "www.tpex.org.tw";
