use crate::core::util::datetime::TaipeiDateTime;
use std::collections::HashMap;

use concat_string::concat_string;

use super::*;

/// 啟動只會回固定狀態碼與 body 的本機 HTTP 伺服器，回傳網址。
async fn spawn_fixed_server(status_line: &'static str, body: &'static str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind local listener");
    let addr = listener.local_addr().expect("local addr");
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf).await;
            let response = format!(
                "HTTP/1.1 {status_line}\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes()).await;
        }
    });
    format!("http://{addr}/api")
}

/// 非 2xx 與 JSON 解析失敗時，錯誤訊息裡的 body 是單行片段（多行 HTML 不會把一筆日誌拆成多行）。
#[tokio::test]
async fn json_errors_flatten_body_to_single_line() {
    let html = "<!DOCTYPE html>\n<html lang=\"en-us\">\n  <head>";

    let url = spawn_fixed_server("502 Bad Gateway", html).await;
    let err = get_json::<serde_json::Value>(&url)
        .await
        .expect_err("502 應回錯誤");
    let message = err.to_string();
    assert!(message.contains("status 502"), "{message}");
    assert!(
        message.ends_with("Body: <!DOCTYPE html> <html lang=\"en-us\"> <head>"),
        "{message}"
    );

    let url = spawn_fixed_server("200 OK", html).await;
    for err in [
        get_json::<serde_json::Value>(&url)
            .await
            .expect_err("不是 JSON"),
        post_use_json::<serde_json::Value, serde_json::Value>(&url, None, None)
            .await
            .expect_err("不是 JSON"),
    ] {
        let message = err.to_string();
        assert!(
            message.starts_with("Error parsing response JSON"),
            "{message}"
        );
        assert!(!message.contains('\n'), "{message}");
    }
}

/// POST：JSON 請求與回應解析成功；表單與無內容兩種寫法都回傳本文；Big5 GET 以 Big5 解讀本文。
#[tokio::test]
async fn post_and_big5_helpers_round_trip_with_local_server() {
    let url = spawn_fixed_server("200 OK", r#"{"ok":true,"count":2}"#).await;
    let body: serde_json::Value = post_use_json(&url, None, Some(&serde_json::json!({"q": 1})))
        .await
        .expect("JSON 回應應可解析");
    assert_eq!(body, serde_json::json!({"ok": true, "count": 2}));

    let url = spawn_fixed_server("200 OK", "form-ok").await;
    let params = HashMap::from([("stock_no", "2330"), ("date", "20261102")]);
    assert_eq!(
        post(&url, None, Some(params))
            .await
            .expect("表單 POST 應成功"),
        "form-ok"
    );
    assert_eq!(
        post(&url, None, None).await.expect("無內容 POST 應成功"),
        "form-ok"
    );

    let url = spawn_fixed_server("200 OK", "big5 ascii body").await;
    assert_eq!(
        get_use_big5(&url).await.expect("Big5 GET 應成功"),
        "big5 ascii body"
    );
}

/// 手動驗證外部 HTTP 來源是否可正常請求。
///
/// 這個測試需要實際連線 TWSE 與 httpbin，預設測試集不應依賴外部網路，
/// 因此標記為 ignored，避免 CI 或離線環境因網路限制而失敗。
#[tokio::test]
#[ignore]
async fn test_request() {
    let url = concat_string!(
        "https://www.twse.com.tw/exchangeReport/FMTQIK?response=json&date=",
        TaipeiDateTime::now().strftime("%Y%m%d").to_string(),
        "&_=",
        TaipeiDateTime::now()
            .timestamp()
            .as_millisecond()
            .to_string()
    );

    tracing::debug!("request_get:{:?}", get(&url, None).await);

    let bytes = reqwest::get("https://httpbin.org/ip")
        .await
        .unwrap()
        .bytes()
        .await;

    println!("bytes: {:#?}", bytes);
}

/// `get` 對本機伺服器回傳 body 全文；它不檢查狀態碼，非 2xx 的 body 照樣回傳（由呼叫端判斷）。
#[tokio::test]
async fn test_get() {
    let url = spawn_fixed_server("200 OK", "hello revenues").await;
    let body = get(&url, None).await.expect("200 應回傳 body");
    assert_eq!(body, "hello revenues");

    let url = spawn_fixed_server("503 Service Unavailable", "down").await;
    let body = get(&url, None).await.expect("get 不檢查狀態碼");
    assert_eq!(body, "down");
}

/// `get_bytes_with_limit` 回傳 2xx body；非 2xx 回錯誤且帶狀態碼。
#[tokio::test]
async fn get_bytes_with_limit_returns_body_or_status_error() {
    let url = spawn_fixed_server("200 OK", "a,b\n1,2").await;
    let body = get_bytes_with_limit(&url, 1024, std::time::Duration::from_secs(5))
        .await
        .expect("200 回 body");
    assert_eq!(body, b"a,b\n1,2");
    let url = spawn_fixed_server("502 Bad Gateway", "oops").await;
    let err = get_bytes_with_limit(&url, 1024, std::time::Duration::from_secs(5))
        .await
        .expect_err("502 回錯誤");
    assert!(err.to_string().contains("502"), "{err}");
}

/// 依序回應每個連線：`cut_first` 筆連線的 body 只傳一半就斷線，之後都完整回應 `body`。
/// 回傳網址與已接受的連線數。
async fn spawn_cut_body_server(
    cut_first: usize,
    body: &'static str,
) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind local listener");
    let addr = listener.local_addr().expect("local addr");
    let accepted = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&accepted);
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let index = counter.fetch_add(1, Ordering::SeqCst);
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf).await;
            let head = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            let sent = if index < cut_first {
                &body[..body.len() / 2]
            } else {
                body
            };
            let _ = stream.write_all(format!("{head}{sent}").as_bytes()).await;
            let _ = stream.shutdown().await;
        }
    });
    (format!("http://{addr}/api"), accepted)
}

/// 標頭收到後 body 讀到一半斷線（2026-11-30 TWSE MI_INDEX 逾時的情形）會重送整個請求。
#[tokio::test]
async fn get_json_retries_when_body_is_cut() {
    use std::sync::atomic::Ordering;

    let (url, accepted) = spawn_cut_body_server(1, r#"{"stat":"OK","rows":[1,2,3]}"#).await;
    let value = get_json::<serde_json::Value>(&url)
        .await
        .expect("第二次完整回應應成功");
    assert_eq!(value["rows"], serde_json::json!([1, 2, 3]));
    assert_eq!(accepted.load(Ordering::SeqCst), 2, "第一次斷線後應重送一次");
}

/// body 超過上限不是傳輸錯誤，重送也一樣，只請求一次。
#[tokio::test]
async fn get_json_does_not_retry_oversized_body() {
    use std::sync::atomic::Ordering;

    let (url, accepted) = spawn_cut_body_server(0, r#"{"stat":"OK"}"#).await;
    let err = get_json_with_limit::<serde_json::Value>(&url, 4)
        .await
        .expect_err("超過上限應失敗");
    assert!(err.to_string().contains("too large"), "{err}");
    assert_eq!(accepted.load(Ordering::SeqCst), 1, "超過上限不應重送");
}

/// 快速失敗模式由呼叫端換來源，body 斷線也不重送。
#[tokio::test]
async fn get_json_fail_fast_does_not_retry_cut_body() {
    use std::sync::atomic::Ordering;

    let (url, accepted) = spawn_cut_body_server(1, r#"{"stat":"OK","rows":[1,2,3]}"#).await;
    let err = fail_fast(get_json::<serde_json::Value>(&url))
        .await
        .expect_err("快速失敗模式應直接回錯誤");
    assert!(
        err.to_string().starts_with("Error reading response body"),
        "{err}"
    );
    assert_eq!(accepted.load(Ordering::SeqCst), 1, "快速失敗模式不應重送");
}

/// 手動驗證正式站可連線；失敗必須讓測試失敗，而不是只記錄日誌。
#[tokio::test]
#[ignore = "需要外部網路"]
async fn test_get_live_site() {
    let body = get("https://jiansoft.mooo.com/stock/revenues", None)
        .await
        .expect("正式站應可連線");
    assert!(!body.is_empty());
}

/// Big5 頁面 body 讀到一半斷線也會重送整個請求；指定逾時的版本相同。
#[tokio::test]
async fn get_use_big5_retries_when_body_is_cut() {
    use std::sync::atomic::Ordering;

    let (url, accepted) = spawn_cut_body_server(1, "big5 ascii page body").await;
    let text = get_use_big5(&url).await.expect("第二次完整回應應成功");
    assert_eq!(text, "big5 ascii page body");
    assert_eq!(accepted.load(Ordering::SeqCst), 2, "第一次斷線後應重送一次");

    let (url, accepted) = spawn_cut_body_server(1, "isin roster").await;
    let text = get_use_big5_with_timeout(&url, std::time::Duration::from_secs(30))
        .await
        .expect("第二次完整回應應成功");
    assert_eq!(text, "isin roster");
    assert_eq!(accepted.load(Ordering::SeqCst), 2);
}
