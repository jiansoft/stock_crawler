//! Big5 編碼的回應：把 `Response` 的內容由 Big5 轉成 UTF-8，以及以 Big5 解讀的 GET。

use std::time::Duration;

use anyhow::{Context, Result};
use async_trait::async_trait;
use reqwest::Response;

use crate::core::util;

/// An asynchronous trait that provides a method to force convert a reqwest::Response body
/// from Big5 encoding to UTF-8 encoding.
#[async_trait]
pub trait TextForceBig5 {
    /// Converts the body of a reqwest::Response from Big5 encoding to UTF-8 encoding.
    ///
    /// This method awaits the bytes of the response, converts them to a `Vec<u8>`,
    /// and then calls `big5_2_utf8` function to perform the encoding conversion.
    ///
    /// # Returns
    ///
    /// * `Result<String>`: A UTF-8 encoded string if the conversion is successful,
    /// or an error if the conversion fails.
    async fn text_force_big5(self) -> Result<String>;
}

/// Implements the TextForceBig5 trait for reqwest::Response.
#[async_trait]
impl TextForceBig5 for Response {
    async fn text_force_big5(mut self) -> Result<String> {
        util::text::big5_2_utf8(self.bytes().await?.as_ref())
    }
}

/// Big5 頁面 body 的大小上限。TWSE 上市 ISIN 名冊約 10 MB，比 JSON 的上限大。
const MAX_BIG5_BODY_BYTES: usize = 32 * 1024 * 1024;

/// 以 Big5 解讀 GET `url` 的回應。
///
/// 標頭收到後讀 body 時逾時或斷線會重送整個請求（同 [`super::get_json`]）；不檢查狀態碼，
/// 非 2xx 的頁面也照樣解碼交給呼叫端解析。
///
/// # Errors
///
/// 請求失敗、body 讀取重送後仍失敗、超過 32 MB 或無法以 Big5 解碼時回傳錯誤。
pub async fn get_use_big5(url: &str) -> Result<String> {
    get_big5(url, None).await
}

/// 同 [`get_use_big5`]，但單次請求逾時改為 `timeout`（用戶端預設 15 秒），給 body 很大的頁面使用。
///
/// # Errors
///
/// 同 [`get_use_big5`]。
pub async fn get_use_big5_with_timeout(url: &str, timeout: Duration) -> Result<String> {
    get_big5(url, Some(timeout)).await
}

async fn get_big5(url: &str, timeout: Option<Duration>) -> Result<String> {
    // context 保留底層錯誤在 source chain。
    let (_status, body) = super::get_body_with_timeout(url, MAX_BIG5_BODY_BYTES, timeout)
        .await
        .context("Error parsing response text use BIG5")?;
    util::text::big5_2_utf8(&body).context("Error parsing response text use BIG5")
}
