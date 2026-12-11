//! `/portfolio/correlation` 的參數與回應：持股報酬的相關係數、波動度與風險貢獻。

use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

/// 持股相關係數的 query string。
#[derive(Debug, Deserialize, IntoParams)]
pub(crate) struct PortfolioCorrelationParams {
    /// 回看幾個交易日，範圍 40–500；省略為 120。
    #[param(minimum = 40, maximum = 500, default = 120)]
    pub(crate) days: Option<u16>,
    /// 會員編號；0（預設）為全部會員合計。
    #[param(minimum = 0, default = 0)]
    #[allow(
        dead_code,
        reason = "由 scope middleware 讀取並驗證後轉成 HoldingView；這裡保留給 OpenAPI 文件"
    )]
    pub(crate) member_id: Option<i64>,
}

/// 一檔持股的風險指標。
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct PortfolioCorrelationHolding {
    /// 股票代號。
    pub(crate) stock_symbol: String,
    /// 股票名稱。
    pub(crate) name: String,
    /// 市值權重（%，只算納入的持股）。
    pub(crate) weight_percent: f64,
    /// 年化波動度（%）。
    pub(crate) volatility_percent: f64,
    /// 與其他持股的平均相關係數；只有一檔時為 `null`。
    pub(crate) average_correlation: Option<f64>,
    /// 占組合風險（變異數）的比例（%）；大於權重代表它放大了組合波動，負值代表有避險效果。
    pub(crate) risk_contribution_percent: f64,
}

/// 兩檔持股的相關係數。
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct CorrelationPairItem {
    /// 第一檔代號（權重較大者）。
    pub(crate) first: String,
    /// 第二檔代號。
    pub(crate) second: String,
    /// 相關係數（-1～1）。
    pub(crate) correlation: f64,
}

/// 持股相關係數與風險貢獻。
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct PortfolioCorrelationResponse {
    /// 會員編號；0 為全部會員合計。
    pub(crate) member_id: i64,
    /// 回看的交易日數。
    pub(crate) days: u16,
    /// 第一個共同交易日；資料不足時為 `null`（以下統計欄位同）。
    pub(crate) from: Option<String>,
    /// 最後一個共同交易日。
    pub(crate) to: Option<String>,
    /// 共同交易日數（所有納入持股都有報酬的日子）。
    pub(crate) observations: usize,
    /// 組合年化波動度（%）。
    pub(crate) volatility_percent: Option<f64>,
    /// 各持股年化波動度依權重的平均（%）。
    pub(crate) weighted_volatility_percent: Option<f64>,
    /// 分散比率：權重平均波動 ÷ 組合波動，越大代表分散效果越好，1 為完全沒有分散。
    pub(crate) diversification_ratio: Option<f64>,
    /// 所有兩兩組合的平均相關係數。
    pub(crate) average_correlation: Option<f64>,
    /// 依權重由大到小。
    pub(crate) holdings: Vec<PortfolioCorrelationHolding>,
    /// 相關係數最高的前 10 對。
    pub(crate) high_pairs: Vec<CorrelationPairItem>,
    /// 相關係數最低的 5 對（由低到高）。
    pub(crate) low_pairs: Vec<CorrelationPairItem>,
    /// 期間內交易日不到八成而沒有納入的代號（新上市、停牌）。
    pub(crate) excluded: Vec<String>,
}
