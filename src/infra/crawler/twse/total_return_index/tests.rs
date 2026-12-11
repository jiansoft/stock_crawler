//! 加權報酬指數爬蟲的測試。

use jiff::civil::date;
use rust_decimal_macros::dec;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::*;

/// 民國日期含前置空白、千分位數值都能解析；格式不符、非正數的列略過。
#[test]
fn points_parse_roc_dates_and_skip_bad_rows() {
    let dto: TotalReturnIndexDto = serde_json::from_str(
        r#"{"stat":"OK","data":[
            [" 92/01/02","4,524.92"],
            ["115/12/11","85,259.23"],
            ["115/13/01","1.00"],
            ["115/12/12/1","1.00"],
            ["115/12/12","--"],
            ["115/12/12","0"],
            ["115/12/12"]
        ]}"#,
    )
    .expect("回應要能反序列化");
    assert_eq!(
        dto.points(),
        vec![
            (date(2003, 1, 2), dec!(4524.92)),
            (date(2026, 12, 11), dec!(85259.23))
        ]
    );
}

/// 查無資料（stat 不是 OK 或沒有 data）回空，不是錯誤。
#[test]
fn points_empty_without_data() {
    let missing: TotalReturnIndexDto =
        serde_json::from_str(r#"{"stat":"很抱歉，沒有符合條件的資料!"}"#).expect("反序列化");
    assert!(missing.points().is_empty());
    let no_rows = TotalReturnIndexDto {
        stat: "OK".to_owned(),
        data: None,
    };
    assert!(no_rows.points().is_empty());
}

/// `visit` 以月份第一天查詢 `MFI94U`。
#[tokio::test]
async fn visit_queries_month_start() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/rwd/zh/TAIEX/MFI94U"))
        .and(query_param("date", "20261201"))
        .and(query_param("response", "json"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "stat": "OK", "data": [["115/12/01", "96,064.46"]]
        })))
        .expect(1)
        .mount(&server)
        .await;

    let dto = crate::core::util::http::mock_origin::with_origins(
        &[("https://www.twse.com.tw", &server.uri())],
        visit(date(2026, 12, 11)),
    )
    .await
    .expect("mock 回應要解析成功");
    assert_eq!(dto.points(), vec![(date(2026, 12, 1), dec!(96064.46))]);
}
