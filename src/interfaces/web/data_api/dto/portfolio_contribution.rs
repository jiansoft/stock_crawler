//! `/portfolio/contribution` 的參數與回應：期間內每檔持股的損益貢獻。

use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

/// 持股損益貢獻的 query string。
#[derive(Debug, Deserialize, IntoParams)]
pub(crate) struct PortfolioContributionParams {
    /// 期間起日（不含當天的漲跌，`YYYY-MM-DD`）；省略為 `to` 往前 30 天。
    pub(crate) from: Option<String>,
    /// 期間迄日（含，`YYYY-MM-DD`）；省略為今天。
    pub(crate) to: Option<String>,
    /// 會員編號；0（預設）為全部會員合計。
    #[param(minimum = 0, default = 0)]
    #[allow(
        dead_code,
        reason = "由 scope middleware 讀取並驗證後轉成 HoldingView；這裡保留給 OpenAPI 文件"
    )]
    pub(crate) member_id: Option<i64>,
}

/// 一檔股票的期間貢獻。
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct PortfolioContributionStock {
    /// 股票代號。
    pub(crate) stock_symbol: String,
    /// 股票名稱。
    pub(crate) name: String,
    /// 期初價值（元）：期間內買進的批次用買進成本，之前就持有的用期初收盤 × 股數。
    pub(crate) start_value: f64,
    /// 期末價值（元）：期間內賣出的批次用賣出金額，其餘用期末收盤 × 股數。
    pub(crate) end_value: f64,
    /// 除息（除權）日在期間內、已入帳的股利（元；股票股利以面額計）。
    pub(crate) dividends: f64,
    /// 貢獻（元）＝期末 − 期初＋股利。
    pub(crate) contribution: f64,
    /// 期間報酬率（%）；期初價值不是正數時為 `null`。
    pub(crate) return_percent: Option<f64>,
    /// 占組合貢獻合計的比例（%）；合計為 0 時為 `null`。合計為負時，正貢獻的比例是負數。
    pub(crate) share_percent: Option<f64>,
    /// 期間內是否有批次賣出（賣出的部分已實現）。
    pub(crate) sold: bool,
}

/// 持股損益貢獻。
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct PortfolioContributionResponse {
    /// 會員編號；0 為全部會員合計。
    pub(crate) member_id: i64,
    /// 期間起日（期初價格取這天以前最後一個交易日的收盤）。
    pub(crate) from: String,
    /// 期間迄日。
    pub(crate) to: String,
    /// 期初價值合計（元）。
    pub(crate) start_value: f64,
    /// 期末價值合計（元）。
    pub(crate) end_value: f64,
    /// 股利合計（元）。
    pub(crate) dividends: f64,
    /// 貢獻合計（元）。
    pub(crate) contribution: f64,
    /// 組合期間報酬率（%，貢獻合計 ÷ 期初價值合計；期間內加碼的成本也算進分母）；
    /// 期初價值不是正數時為 `null`。
    pub(crate) return_percent: Option<f64>,
    /// 每檔貢獻，由大到小。
    pub(crate) stocks: Vec<PortfolioContributionStock>,
}
