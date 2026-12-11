//! # 共用 HTTP 客戶端
//!
//! 對外的請求函式（[`get`]、[`get_json`]、[`post()`]、[`post_use_json`] 等）都在這裡；
//! 送出與重試在 `send` 子模組，敏感資訊遮罩在 `redact` 子模組。

use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use once_cell::sync::OnceCell;
use reqwest::{Client, Method, RequestBuilder, Response, header, header::SET_COOKIE};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::core::util;

/// HTML 解析輔助工具。
mod big5;
pub mod element;
/// 測試專用：把正式站來源改送到本機 mock server。
#[cfg(test)]
pub(crate) mod mock_origin;
mod post;
/// 日誌與錯誤訊息的敏感資訊遮罩。
mod redact;
/// 請求的送出與重試。
mod send;
// 隨機 User-Agent 產生器。
pub mod user_agent;

pub use big5::{TextForceBig5, get_use_big5, get_use_big5_with_timeout};
pub use post::{post, post_use_json};
pub use redact::{redact_secrets, redact_url};
pub use send::{fail_fast, summarized};
use send::{send, send_with_client};

/// A singleton instance of the reqwest client.
static CLIENT: OnceCell<Client> = OnceCell::new();

/// HTTP 回應 body 的大小上限（8 MiB）。
///
/// 正常來源（TWSE/TPEx JSON、財經網站頁面）最大約 1～2 MiB，8 MiB 已留足
/// 餘裕；異常或惡意的 upstream 若回傳超大 body，舊版會全部讀進記憶體，
/// 可能造成高記憶體使用甚至 OOM。超限時中止讀取並回傳錯誤。
///
/// 已知會超過的全市場資料（例如董監持股明細約 10 MiB）改用
/// [`get_json_with_limit`] 個別放寬。
const MAX_RESPONSE_BODY_BYTES: usize = 8 * 1024 * 1024;

/// 以「逐塊讀取 + 大小上限」讀取 HTTP 回應 body。
///
/// 讀取策略（保母級說明）：
/// 1. 若回應有 `Content-Length` 標頭，先檢查宣告大小——超限就連第一個
///    位元組都不讀，直接回報錯誤。
/// 2. 沒有或通過宣告檢查後，改用 `Response::chunk()` 一塊一塊地讀；
///    每讀一塊就累計大小，超過上限立即中止（`Content-Length` 可以造假
///    或缺席，所以實際讀取仍要逐塊把關）。
///
/// 這取代了 `res.bytes()` / `res.text()` 這類「一次全部讀進記憶體、
/// 沒有上限」的讀法。
async fn read_limited_body(mut res: Response, url: &str, max_bytes: usize) -> Result<Vec<u8>> {
    // 錯誤訊息中的 URL 一律先脫敏，避免把 Telegram token 等敏感片段寫進 log。
    let safe_url = redact_url(url);

    // 第一道：宣告大小檢查（若 upstream 有提供）。
    if let Some(content_length) = res.content_length()
        && content_length > max_bytes as u64
    {
        bail!(
            "response body too large for {safe_url}: content-length {content_length} bytes exceeds limit {max_bytes}"
        );
    }

    // 第二道：實際逐塊累積，逐塊檢查。chunk() 回傳 Ok(None) 代表 body 讀完。
    let mut body: Vec<u8> = Vec::new();
    while let Some(chunk) = res
        .chunk()
        .await
        .with_context(|| format!("Error reading response body from {safe_url}"))?
    {
        if body.len() + chunk.len() > max_bytes {
            bail!("response body too large for {safe_url}: exceeds limit {max_bytes} bytes");
        }
        body.extend_from_slice(&chunk);
    }

    Ok(body)
}

#[derive(Serialize, Deserialize)]
/// An empty struct to represent an empty request or response.
pub struct Empty {}

/// Returns the reqwest client singleton instance or creates one if it doesn't exist.
///
/// # Returns
///
/// * Result<&'static Client>: A reference to the reqwest client instance,
///   or an error if the client cannot be created.
fn get_client() -> Result<&'static Client> {
    CLIENT.get_or_try_init(|| {
        util::ensure_rustls_crypto_provider();

        Client::builder()
            // ===== 壓縮 =====
            // Accept-Encoding 是協商式的：只宣告 gzip/brotli，站方會自動改用支援的編碼。
            // 不啟用 zstd 以減少一個原生解壓依賴（Cargo.toml 已移除該 feature）。
            .brotli(true)
            .gzip(true)
            // ===== 超時設置 =====
            .connect_timeout(Duration::from_secs(8))
            .timeout(Duration::from_secs(15))
            // ===== TCP 優化 =====
            .tcp_nodelay(true)
            .tcp_keepalive(Duration::from_secs(60))
            // ===== HTTP/2 優化 =====
            // 注意：移除 http2_prior_knowledge() 和 http2_adaptive_window()
            // 因為某些 API（如 Telegram）對 HTTP/2 幀大小有特殊要求
            // 讓 reqwest 自動協商協議版本更安全
            .http2_keep_alive_interval(Duration::from_secs(30))
            .http2_keep_alive_timeout(Duration::from_secs(10))
            .http2_keep_alive_while_idle(true)
            // ===== 連接池 =====
            .pool_max_idle_per_host(20)
            // 閒置超過 30 秒就不再重用：不少站台的 keep-alive 比 90 秒短，重用到對方已關掉的連線
            // 會在送出時立刻失敗（IncompleteMessage）。盤中輪詢的間隔遠小於 30 秒，不影響重用。
            .pool_idle_timeout(Duration::from_secs(30))
            // ===== Cookie 和重定向 =====
            // 大部分 crawler 都是 stateless request；避免把各站點回傳的 cookie
            // 長期保留在全域 client 內，造成盤中輪詢時記憶體工作集持續增長。
            .redirect(reqwest::redirect::Policy::limited(5))
            // ===== Headers =====
            .referer(true)
            .user_agent(user_agent::gen_random_ua())
            .build()
            // context 保留 reqwest 原始錯誤在 source chain，不再壓成純文字。
            .context("Failed to create reqwest client")
    })
}

/// Performs an HTTP GET request and deserializes the JSON response into the specified type.
///
/// # Type Parameters
///
/// * `RES`: The type to deserialize the JSON response into. It must implement `DeserializeOwned`.
///
/// # Arguments
///
/// * `url`: The URL to send the GET request to.
///
/// # Returns
///
/// * `Result<RES>`: The deserialized response, or an error if the request fails or the response cannot be deserialized.
pub async fn get_json<RES: DeserializeOwned>(url: &str) -> Result<RES> {
    get_json_with_limit(url, MAX_RESPONSE_BODY_BYTES).await
}

/// 與 [`get_json`] 相同，但 body 大小上限改用 `max_body_bytes`。
///
/// 只給已知會超過預設上限的全市場資料使用（例如董監持股明細，解壓後約 10 MiB）；
/// 上限仍要設，避免異常回應把記憶體吃光。
pub async fn get_json_with_limit<RES: DeserializeOwned>(
    url: &str,
    max_body_bytes: usize,
) -> Result<RES> {
    // 以「串流 + 大小上限」讀取 body，取代無上限的 res.bytes()；讀到一半中斷時重送整個請求。
    let (status, res_body) = get_body(url, max_body_bytes).await?;
    let res_body_preview = String::from_utf8_lossy(res_body.as_ref());
    let safe_url = redact_url(url);

    if !status.is_success() {
        return Err(anyhow!(
            "HTTP request failed with status {} for {}. Body: {}",
            status,
            safe_url,
            util::text::log_snippet(&res_body_preview, 200)
        ));
    }

    // with_context 保留 serde 原始錯誤在 source chain；
    // 錯誤訊息中的 body 一律用 truncate 依字元截斷成固定長度片段。
    serde_json::from_slice(res_body.as_ref()).with_context(|| {
        format!(
            "Error parsing response JSON from {}. Body: {}",
            safe_url,
            util::text::log_snippet(&res_body_preview, 200)
        )
    })
}

/// 讀取 body 時傳輸中斷，最多嘗試的次數（含第一次）。
const MAX_BODY_ATTEMPTS: u32 = 3;

/// GET `url` 並讀取不超過 `max_body_bytes` 的 body，回傳狀態碼與 body。
///
/// [`send()`] 的網路重試只涵蓋「收到回應標頭之前」的失敗；標頭到了、讀 body 時才逾時或斷線會直接失敗。
/// 2026-11-30 15:00 TWSE `MI_INDEX` 的標頭 10 秒才到、body 讀到 15 秒逾時，收盤匯總因此中止，
/// 市值通知延到 17:00 完整性檢查才補發。這裡在 body 讀取發生傳輸錯誤時重送整個請求，
/// 最多 [`MAX_BODY_ATTEMPTS`] 次，間隔 1、2 秒；body 超過上限不重試，快速失敗模式（[`fail_fast`]）
/// 交給呼叫端換來源，也不重試。
async fn get_body(url: &str, max_body_bytes: usize) -> Result<(reqwest::StatusCode, Vec<u8>)> {
    get_body_with_timeout(url, max_body_bytes, None).await
}

/// [`get_body`] 並可指定單次請求逾時 `timeout`（`None` 為用戶端預設的 15 秒），給 body 很大、15 秒內
/// 不一定讀得完的頁面使用。
async fn get_body_with_timeout(
    url: &str,
    max_body_bytes: usize,
    timeout: Option<Duration>,
) -> Result<(reqwest::StatusCode, Vec<u8>)> {
    let mut attempt = 0u32;
    loop {
        attempt += 1;
        let res = match timeout {
            Some(timeout) => {
                send(
                    Method::GET,
                    url,
                    None,
                    Some(move |rb: RequestBuilder| rb.timeout(timeout)),
                    None,
                )
                .await?
            }
            None => get_response(url, None).await?,
        };
        let status = res.status();
        match read_limited_body(res, url, max_body_bytes).await {
            Ok(body) => return Ok((status, body)),
            Err(why)
                if attempt < MAX_BODY_ATTEMPTS
                    && !send::is_fail_fast()
                    && is_body_transport_error(&why) =>
            {
                // reqwest 的錯誤文字含完整網址，先遮罩再記錄。
                let error = redact_secrets(&format!("{why:#}"));
                tracing::warn!(url = %redact_url(url), attempt, error = %error, "http.body_retry");
                tokio::time::sleep(Duration::from_secs(u64::from(attempt))).await;
            }
            Err(why) => return Err(why),
        }
    }
}

/// body 讀取失敗是否為傳輸錯誤（逾時、連線中斷）：錯誤鏈裡有 `reqwest::Error` 才算；
/// 超過大小上限是 [`read_limited_body`] 自己回報的錯誤，重送也一樣，不算。
fn is_body_transport_error(err: &anyhow::Error) -> bool {
    err.chain()
        .any(|cause| cause.downcast_ref::<reqwest::Error>().is_some())
}

/// 以單次逾時 `timeout`（取代用戶端預設的 15 秒）GET `url`，回傳不超過 `max_body_bytes` 的 2xx body。
///
/// 給一次下載數 MiB 開放資料的來源使用：15 秒內讀不完整個 body 時，預設逾時會在讀到一半中斷。
///
/// # Errors
///
/// 請求失敗、逾時、body 超過上限或狀態碼不是 2xx 時回傳錯誤（訊息中的網址已遮罩）。
pub async fn get_bytes_with_limit(
    url: &str,
    max_body_bytes: usize,
    timeout: Duration,
) -> Result<Vec<u8>> {
    let res = send(
        Method::GET,
        url,
        None,
        Some(move |rb: RequestBuilder| rb.timeout(timeout)),
        None,
    )
    .await?;
    let status = res.status();
    let body = read_limited_body(res, url, max_body_bytes).await?;
    if !status.is_success() {
        return Err(anyhow!(
            "HTTP request failed with status {} for {}. Body: {}",
            status,
            redact_url(url),
            util::text::log_snippet(&String::from_utf8_lossy(&body), 200)
        ));
    }
    Ok(body)
}

/// 執行 HTTP GET 並回傳原始 `Response`。
///
/// 這個 helper 保留呼叫端自行處理 status code、header 與 body 的彈性，
/// 適合需要讀取 cookie、串流或非文字內容的情境。
pub async fn get_response(url: &str, headers: Option<header::HeaderMap>) -> Result<Response> {
    send(Method::GET, url, headers, None::<fn(_) -> _>, None).await
}

/// 使用指定 client 執行 HTTP GET。
///
/// 這個 helper 讓來源模組可以套用專用 transport profile，
/// 同時仍沿用共用的重試、semaphore 與 HTTP diagnostics。
pub(crate) async fn get_response_with_client(
    client: &Client,
    url: &str,
    headers: Option<header::HeaderMap>,
) -> Result<Response> {
    send_with_client(client, Method::GET, url, headers, None::<fn(_) -> _>, None).await
}

/// Performs an HTTP GET request and returns the response as text.
///
/// # Arguments
///
/// * `url`: The URL to send the GET request to.
///
/// # Returns
///
/// * `Result<String>`: The response text, or an error if the request fails or the response cannot be parsed.
pub async fn get(url: &str, headers: Option<header::HeaderMap>) -> Result<String> {
    // context 保留 reqwest 原始錯誤在 source chain。
    // 注意：text() 會依 Content-Type 的 charset 解碼，因此這裡不改用
    // read_limited_body（其為原始位元組，套 UTF-8 lossy 會弄壞非 UTF-8 頁面）。
    get_response(url, headers)
        .await?
        .text()
        .await
        .context("Error parsing response text")
}

/// 從 HTTP 回應標頭萃取 `Set-Cookie` 並串成單一 cookie 字串。
///
/// 若回應中沒有任何 `Set-Cookie`，則回傳 `None`。
pub fn extract_cookies(response: &Response) -> Option<String> {
    let cookies: Vec<String> = response
        .headers()
        .get_all(SET_COOKIE)
        .iter()
        .filter_map(|val| val.to_str().ok()) // ✅ 安全處理
        .map(String::from)
        .collect();

    if cookies.is_empty() {
        None
    } else {
        Some(cookies.join("; "))
    }
}

/// HTTP 層已改用 `tracing::*!()` 輸出，不再有獨立的 channel queue。
/// 保留此函式供呼叫端相容，永遠回傳零值摘要。
pub(crate) fn diagnostics_snapshot() -> crate::core::logging::LoggerRuntimeStatus {
    crate::core::logging::LoggerRuntimeStatus::default()
}

#[cfg(test)]
mod tests;
