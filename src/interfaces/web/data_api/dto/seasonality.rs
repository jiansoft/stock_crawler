//! `/market/seasonality` 的參數與回應：大盤或個股的月份季節性。

use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

/// 月份季節性的 query string。
#[derive(Debug, Deserialize, IntoParams)]
pub(crate) struct SeasonalityParams {
    /// 股票代號；省略或 `TAIEX` 為加權指數。
    pub(crate) symbol: Option<String>,
    /// 統計最近幾個完整年度的月份，範圍 1–30；省略為 10。
    #[param(minimum = 1, maximum = 30, default = 10)]
    pub(crate) years: Option<u8>,
}

/// 某一年該月份的報酬。
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct SeasonalityYearValue {
    /// 西元年。
    pub(crate) year: i16,
    /// 當月報酬（%）。
    pub(crate) percent: f64,
}

/// 一個月份歷年的報酬統計。
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct SeasonalityMonth {
    /// 月份 1～12。
    pub(crate) month: i8,
    /// 有資料的年數。
    pub(crate) years: usize,
    /// 平均報酬（%）。
    pub(crate) average_percent: f64,
    /// 中位數報酬（%）。
    pub(crate) median_percent: f64,
    /// 上漲年數占比（%）。
    pub(crate) positive_rate: f64,
    /// 報酬最好的一年。
    pub(crate) best: SeasonalityYearValue,
    /// 報酬最差的一年。
    pub(crate) worst: SeasonalityYearValue,
}

/// 月份季節性。
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct SeasonalityResponse {
    /// `TAIEX` 或股票代號。
    pub(crate) symbol: String,
    /// 名稱。
    pub(crate) name: String,
    /// 要求的年數。
    pub(crate) years: u8,
    /// 第一個納入的月份 `YYYY-MM`；沒有資料時為 `null`。
    pub(crate) from: Option<String>,
    /// 最後一個納入的月份 `YYYY-MM`（不含尚未結束的本月）。
    pub(crate) to: Option<String>,
    /// 本月月份，方便對照。
    pub(crate) current_month: i8,
    /// 報酬口徑：`price`（加權指數，不含息）或 `total`（個股，以參考價計算、含除權息）。
    pub(crate) basis: String,
    /// 依月份排序；沒有資料的月份不列。
    pub(crate) months: Vec<SeasonalityMonth>,
}
