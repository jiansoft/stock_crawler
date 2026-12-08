//! `/market/public-offerings` 的 request、response 與 OpenAPI schema（股票公開申購）。

use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

/// OpenAPI 文件使用的申購狀態。
#[derive(ToSchema)]
#[schema(rename_all = "snake_case")]
#[allow(dead_code)] // 此 enum 僅提供 OpenAPI schema；runtime 以 String 回傳。
pub(crate) enum PublicOfferingStatusValue {
    /// 申購期間未到。
    Upcoming,
    /// 申購中。
    Open,
    /// 申購已截止，等待抽籤。
    AwaitingDraw,
    /// 已抽籤。
    Drawn,
}

/// 一檔公開申購。
///
/// 承銷資料取自證交所「公開申購公告－抽籤日程表」；參考市價是興櫃最新成交價（不是興櫃股時為
/// 資料庫最新收盤價）；扣款日、還款日是依「截止日／抽籤日的次一營業日」推算，以券商公告為準。
#[derive(Debug, Clone, Serialize, ToSchema)]
pub(crate) struct PublicOfferingItem {
    /// 股票代號。
    pub(crate) stock_symbol: String,
    /// 股票名稱。
    pub(crate) name: String,
    /// 發行市場，例如 `初上市`、`初上櫃`、`第一上市公司初上市`。
    pub(crate) market: String,
    /// 申購狀態代碼。
    #[schema(value_type = PublicOfferingStatusValue)]
    pub(crate) status: String,
    /// 申購狀態中文名稱。
    pub(crate) status_label: String,
    /// 承銷價（元）；申購期間多為暫定價。
    pub(crate) offering_price: Option<f64>,
    /// 承銷價是否已定案（實際承銷價已公布）。
    pub(crate) offering_price_final: bool,
    /// 參考市價（元）。
    pub(crate) reference_price: Option<f64>,
    /// 溢價差（參考市價減承銷價，元）。
    pub(crate) premium: Option<f64>,
    /// 溢價差報酬率（溢價差除以承銷價，%）。
    pub(crate) premium_percent: Option<f64>,
    /// 中籤一件的預估價差（溢價差乘以每件申購股數，元）。
    pub(crate) expected_profit: Option<f64>,
    /// 每件申購股數。
    pub(crate) subscription_shares: Option<i64>,
    /// 承銷股數。
    pub(crate) underwriting_shares: Option<i64>,
    /// 申購開始日 `YYYY-MM-DD`。
    pub(crate) offering_start_date: Option<String>,
    /// 申購截止日 `YYYY-MM-DD`。
    pub(crate) offering_end_date: Option<String>,
    /// 扣款日（截止日的次一營業日）`YYYY-MM-DD`。
    pub(crate) payment_date: Option<String>,
    /// 抽籤日 `YYYY-MM-DD`。
    pub(crate) drawing_date: Option<String>,
    /// 未中籤退款日（抽籤日的次一營業日）`YYYY-MM-DD`。
    pub(crate) refund_date: Option<String>,
    /// 撥券日（上市、上櫃日，即匯入集保日）`YYYY-MM-DD`。
    pub(crate) issue_date: Option<String>,
    /// 主辦券商。
    pub(crate) lead_underwriter: String,
    /// 總合格件數；抽籤前為 `null`。
    pub(crate) qualified_applications: Option<i64>,
    /// 中籤率（%）；抽籤前為 `null`。
    pub(crate) winning_rate: Option<f64>,
}

/// 公開申購清單的成功回應。
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct PublicOfferingsResponse {
    /// 計算申購狀態用的日期（台北時區今天）`YYYY-MM-DD`。
    pub(crate) data_as_of: String,
    /// 依申購開始日新到舊、同日依代號排序。
    pub(crate) offerings: Vec<PublicOfferingItem>,
}

/// 公開申購清單 endpoint 的 query string。
#[derive(Debug, Deserialize, IntoParams)]
pub(crate) struct PublicOfferingsParams {
    /// 另列抽籤日在最近幾天內的已截止項目，預設 14，範圍 0–90。
    #[param(minimum = 0, maximum = 90, default = 14)]
    pub(crate) recent_days: Option<i32>,
}
