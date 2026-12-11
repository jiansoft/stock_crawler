//! `/stocks/{symbol}/institutional-cost` 的參數與回應：法人買超均價。

use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

/// 法人買超均價的 query string（目前沒有參數，保留給 OpenAPI）。
#[derive(Debug, Deserialize, IntoParams)]
pub(crate) struct InstitutionalCostParams {}

/// 一類法人在一個區間的買賣超與均價。
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct InstitutionalCostItem {
    /// `foreign`（外資）、`trust`（投信）、`dealer`（自營商）或 `total`（三大法人合計）。
    pub(crate) investor: String,
    /// 區間：最近幾個有籌碼資料的交易日（20、60、120、240）。
    pub(crate) window: usize,
    /// 實際涵蓋的交易日數。
    pub(crate) days: usize,
    /// 區間淨買賣超（張）。
    pub(crate) net_lots: i64,
    /// 淨買超天數。
    pub(crate) buy_days: usize,
    /// 淨賣超天數。
    pub(crate) sell_days: usize,
    /// 淨買超那些天的買超合計（張）。
    pub(crate) buy_lots: i64,
    /// 淨買超那些天的成交均價，依買超張數加權（元）；沒有買超日為 `null`。
    pub(crate) buy_price: Option<f64>,
    /// 淨賣超那些天的賣超合計（張，正數）。
    pub(crate) sell_lots: i64,
    /// 淨賣超那些天的成交均價，依賣超張數加權（元）。
    pub(crate) sell_price: Option<f64>,
    /// 最新收盤相對買超均價（%）；正值代表法人買超部位帳面獲利。
    pub(crate) close_vs_buy_percent: Option<f64>,
}

/// 法人買超均價。
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct InstitutionalCostResponse {
    /// 股票代號。
    pub(crate) stock_symbol: String,
    /// 最新一筆籌碼資料的日期；沒有資料時為 `null`。
    pub(crate) date: Option<String>,
    /// 最新收盤價。
    pub(crate) closing_price: Option<f64>,
    /// 依法人（外資、投信、自營商、合計）再依區間排序。
    pub(crate) items: Vec<InstitutionalCostItem>,
}
