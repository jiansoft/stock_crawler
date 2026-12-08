//! `/market/public-offerings` handler 的測試：DTO 轉換、參數驗證與以 mock server 取代外部來源的整段流程。

use axum::body::to_bytes;
use rust_decimal_macros::dec;
use wiremock::MockServer;

use super::*;
use crate::app::calculation::public_offering::tests::mount_mock_sources;
use crate::app::calculation::public_offering::{OfferingStatus, Premium};
use crate::core::util::datetime::ymd;
use crate::core::util::http::mock_origin::with_origins;
use crate::infra::crawler::twse::public::Public;

fn day(month: u32, date: u32) -> Date {
    ymd(2026, month, date).expect("測試日期合法")
}

#[test]
fn to_response_maps_fields_and_expected_profit() {
    let mut public = Public::new("4565".to_string(), "宏偉".to_string(), "初上櫃".to_string());
    public.offering_start_date = Some(day(12, 8));
    public.offering_end_date = Some(day(12, 10));
    public.drawing_date = Some(day(12, 14));
    public.issue_date = Some(day(12, 18));
    public.offering_price = Some(dec!(72));
    public.subscription_shares = Some(1000);
    public.underwriting_shares = Some(1_449_000);
    public.lead_underwriter = "中國信託".to_string();
    let offering = PublicOffering {
        public,
        status: OfferingStatus::Open,
        reference_price: Some(dec!(96.5)),
        premium: Some(Premium {
            gap: dec!(24.5),
            percent: dec!(34.03),
        }),
        payment_date: Some(day(12, 11)),
        refund_date: Some(day(12, 15)),
    };

    let response = to_response(day(12, 8), vec![offering]);

    assert_eq!(response.data_as_of, "2026-12-08");
    let item = &response.offerings[0];
    assert_eq!(item.status, "open");
    assert_eq!(item.status_label, "申購中");
    assert_eq!(item.premium_percent, Some(34.03));
    assert_eq!(
        item.expected_profit,
        Some(24500.0),
        "溢價差 × 每件 1,000 股"
    );
    assert_eq!(item.payment_date.as_deref(), Some("2026-12-11"));
    assert_eq!(item.refund_date.as_deref(), Some("2026-12-15"));
    assert_eq!(item.issue_date.as_deref(), Some("2026-12-18"));
    assert_eq!(item.winning_rate, None);
    assert_eq!(item.name, "宏偉");
}

#[tokio::test]
async fn public_offerings_rejects_out_of_range_recent_days() {
    for recent_days in [-1, 91] {
        let response = public_offerings(Query(PublicOfferingsParams {
            recent_days: Some(recent_days),
        }))
        .await;
        assert_eq!(
            response.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "recent_days={recent_days}"
        );
    }
}

#[tokio::test]
async fn public_offerings_returns_list_from_sources() {
    let twse = MockServer::start().await;
    let tpex = MockServer::start().await;
    mount_mock_sources(&twse, &tpex).await;

    let (twse_uri, tpex_uri) = (twse.uri(), tpex.uri());
    let origins = [
        ("https://www.twse.com.tw", twse_uri.as_str()),
        ("https://www.tpex.org.tw", tpex_uri.as_str()),
    ];
    let response = with_origins(
        &origins,
        public_offerings(Query(PublicOfferingsParams { recent_days: None })),
    )
    .await;

    // 快取由同一份 mock 資料填入（見 mount_mock_sources），不論誰先填都一樣；清單內容依今天而定，
    // 這裡只驗證回應形狀與公債不列入。
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("讀得到 body");
    let json: serde_json::Value = serde_json::from_slice(&bytes).expect("JSON");
    let offerings = json["offerings"].as_array().expect("offerings 陣列");
    assert!(
        offerings
            .iter()
            .all(|item| item["market"] != "中央登錄公債"),
        "{json}"
    );
    assert_eq!(json["data_as_of"], today().to_string());
}
