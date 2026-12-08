//! emerging_quote 的測試：價格的退回順序與 mock server 取代櫃買中心的整段抓取。

use rust_decimal_macros::dec;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::*;
use crate::core::util::http::mock_origin::with_origins;

fn raw(code: &str, latest: &str, average: &str, previous: &str) -> EmergingQuoteRaw {
    EmergingQuoteRaw {
        code: code.to_string(),
        latest_price: latest.to_string(),
        average: average.to_string(),
        previous_average_price: previous.to_string(),
    }
}

#[test]
fn parse_items_falls_back_from_latest_to_averages() {
    let quotes = parse_items(vec![
        raw("4565", "96.5", "94.5", "93.58"),
        raw("7872", "", "37.06", "36.2"),
        raw("8058", "0", "0", "73.93"),
        raw("9999", "-", "", "0"),
        raw(" ", "10", "10", "10"),
    ]);

    assert_eq!(
        quotes,
        vec![
            EmergingQuote {
                stock_symbol: "4565".to_string(),
                price: dec!(96.5)
            },
            EmergingQuote {
                stock_symbol: "7872".to_string(),
                price: dec!(37.06)
            },
            EmergingQuote {
                stock_symbol: "8058".to_string(),
                price: dec!(73.93)
            },
        ],
        "沒有成交價時依序改用當日均價、前一日均價；三者都沒有或沒有代號的列略過"
    );
}

#[tokio::test]
async fn visit_reads_tpex_open_api() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/openapi/v1/tpex_esb_latest_statistics"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
            {"Date": "1151208", "SecuritiesCompanyCode": "4565", "CompanyName": "宏偉",
             "PreviousAveragePrice": "93.58", "Average": "94.5", "LatestPrice": "96.5"}
        ])))
        .expect(1)
        .mount(&server)
        .await;

    let uri = server.uri();
    let origins = [("https://www.tpex.org.tw", uri.as_str())];
    let quotes = with_origins(&origins, visit())
        .await
        .expect("mock 回應正常時應成功");

    assert_eq!(quotes.len(), 1);
    assert_eq!(quotes[0].price, dec!(96.5));
}
