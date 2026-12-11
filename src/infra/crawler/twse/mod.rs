// 上市股票減資恢復買賣參考價格
pub mod capital_reduction;
// 三大法人買賣超與融資融券餘額
pub mod chip;
// 台股財報
pub mod eps;
/// ETF 資訊
pub mod etf;
/// ETF 預估淨值、折溢價與受益單位（MIS）
pub mod etf_nav;
// 上市除權除息預告表
pub mod ex_dividend_announcement;
// 上市除權除息計算結果表（已除權息的實際日期與息值）
pub mod ex_right_result;
/// 台股休市日期
pub mod holiday_schedule;
/// 國際證券辨識
pub mod international_securities_identification_number;
/// 上市每日漲跌停價（TWT84U）。
pub mod price_limit;
/// 公開申購公告-抽籤日程表
pub mod public;
/// 外資及陸資投資持股
pub mod qualified_foreign_institutional_investor;
/// 台股收盤報價-上市
pub mod quote;
/// 月營收
pub mod revenue;
// 變更面額與 ETF 分割（反分割）恢復買賣參考價格
pub mod split;
// 個股日成交資訊（單一股票、整個月）
pub mod stock_day;
/// 終止上市公司
pub mod suspend_listing;
/// 台股加權指數
pub mod taiwan_capitalization_weighted_stock_index;
/// 發行量加權股價報酬指數（`MFI94U`）
pub mod total_return_index;
/// 個股日本益比與股價淨值比（BWIBBU_d，可查歷史日期）
pub mod valuation_ratio;

pub const HOST: &str = "twse.com.tw";
