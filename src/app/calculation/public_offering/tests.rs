//! public_offering 的測試：狀態、溢價、營業日推算、清單整理，以及以 mock server 取代三個外部來源。

use rust_decimal_macros::dec;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::*;
use crate::core::util::datetime::ymd;
use crate::core::util::http::mock_origin::with_origins;

fn day(month: u32, date: u32) -> Date {
    ymd(2026, month, date).expect("測試日期合法")
}

/// 申購期間 12/08～12/10、12/14 抽籤的一檔（對照 2026-12-08 證交所公告的宏偉）。
fn offering(symbol: &str, market: &str, start: u32) -> Public {
    let mut public = Public::new(
        symbol.to_string(),
        format!("測試{symbol}"),
        market.to_string(),
    );
    public.offering_start_date = Some(day(12, start));
    public.offering_end_date = Some(day(12, start + 2));
    public.drawing_date = Some(day(12, start + 6));
    public.offering_price = Some(dec!(72));
    public
}

#[test]
fn status_follows_offering_dates() {
    let public = offering("4565", "初上櫃", 8);
    assert_eq!(status(&public, day(12, 7)), Some(OfferingStatus::Upcoming));
    assert_eq!(status(&public, day(12, 8)), Some(OfferingStatus::Open));
    assert_eq!(status(&public, day(12, 10)), Some(OfferingStatus::Open));
    assert_eq!(
        status(&public, day(12, 11)),
        Some(OfferingStatus::AwaitingDraw)
    );
    assert_eq!(status(&public, day(12, 14)), Some(OfferingStatus::Drawn));

    let mut no_drawing = public.clone();
    no_drawing.drawing_date = None;
    assert_eq!(
        status(&no_drawing, day(12, 20)),
        Some(OfferingStatus::AwaitingDraw),
        "抽籤日未公布時截止後一律待抽籤"
    );
    let mut no_dates = public;
    no_dates.offering_start_date = None;
    assert_eq!(status(&no_dates, day(12, 8)), None);
}

#[test]
fn status_codes_and_labels() {
    let all = [
        OfferingStatus::Upcoming,
        OfferingStatus::Open,
        OfferingStatus::AwaitingDraw,
        OfferingStatus::Drawn,
    ];
    let codes: Vec<&str> = all.iter().map(|status| status.code()).collect();
    let labels: Vec<&str> = all.iter().map(|status| status.label()).collect();
    assert_eq!(codes, ["upcoming", "open", "awaiting_draw", "drawn"]);
    assert_eq!(labels, ["申購期間未到", "申購中", "待抽籤", "已抽籤"]);
}

#[test]
fn premium_uses_offering_price_as_denominator() {
    let value = premium(Some(dec!(72)), Some(dec!(96.5))).expect("兩個價格都有");
    assert_eq!(value.gap, dec!(24.5));
    assert_eq!(value.percent, dec!(34.03), "與券商申購頁的 34.03% 一致");

    let negative = premium(Some(dec!(115)), Some(dec!(100))).expect("折價也要算");
    assert_eq!(negative.gap, dec!(-15));
    assert_eq!(negative.percent, dec!(-13.04));

    assert_eq!(premium(None, Some(dec!(10))), None);
    assert_eq!(premium(Some(dec!(10)), None), None);
    assert_eq!(premium(Some(dec!(0)), Some(dec!(10))), None);
    assert_eq!(premium(Some(dec!(10)), Some(dec!(0))), None);
}

#[test]
fn next_business_day_skips_weekends_and_holidays() {
    let none = HashSet::new();
    assert_eq!(
        next_business_day(day(12, 10), &none),
        day(12, 11),
        "週四 → 週五"
    );
    assert_eq!(
        next_business_day(day(12, 11), &none),
        day(12, 14),
        "週五 → 下週一"
    );
    let holidays = HashSet::from([day(12, 14)]);
    assert_eq!(
        next_business_day(day(12, 11), &holidays),
        day(12, 15),
        "週一休市再順延"
    );
}

#[test]
fn build_filters_sorts_and_derives_dates() {
    let mut old = offering("1111", "初上市", 1);
    old.offering_start_date = Some(day(10, 1));
    old.offering_end_date = Some(day(10, 3));
    old.drawing_date = Some(day(10, 7));
    let mut no_dates = offering("2222", "初上市", 8);
    no_dates.offering_end_date = None;
    let sources = Sources {
        publics: vec![
            offering("8058", "初上市", 7),
            offering("A151IE", EXCLUDED_MARKET, 8),
            old,
            no_dates,
            offering("4565", "初上櫃", 8),
            offering("7874", "第一上市公司初上市", 10),
        ],
        reference_prices: HashMap::from([("4565".to_string(), dec!(96.5))]),
        holidays: HashSet::new(),
    };

    let result = build(sources, day(12, 8), 30);

    let symbols: Vec<&str> = result
        .iter()
        .map(|item| item.public.stock_symbol.as_str())
        .collect();
    assert_eq!(
        symbols,
        ["7874", "4565", "8058"],
        "排除公債、缺日期與 30 天前抽籤的列，依申購開始日新到舊"
    );
    let hongwei = &result[1];
    assert_eq!(hongwei.status, OfferingStatus::Open);
    assert_eq!(hongwei.reference_price, Some(dec!(96.5)));
    assert_eq!(
        hongwei.premium.map(|value| value.percent),
        Some(dec!(34.03))
    );
    assert_eq!(hongwei.payment_date, Some(day(12, 11)));
    assert_eq!(hongwei.refund_date, Some(day(12, 15)));
    assert_eq!(result[0].status, OfferingStatus::Upcoming);
    assert_eq!(result[0].premium, None, "沒有參考市價時不算溢價");
}

/// 證交所公告：一檔興櫃、一檔公債。
fn public_form() -> serde_json::Value {
    serde_json::json!({
        "stat": "OK", "date": "2026", "title": "公開申購公告-抽籤日程表",
        "fields": [], "notes": [], "total": 2,
        "data": [
            ["1", "115/12/14", "宏偉", "4565", "初上櫃", "115/12/08", "115/12/10", "1,449,000",
             "1,449,000", "72", "未訂出", "115/12/18", "中國信託", "1,000", "未訂出", "0", "0", ""],
            ["2", "115/12/07", "115央債甲09", "A151IE", "中央登錄公債", "115/11/27", "115/12/03",
             "100,000", "100,000", "101.141", "101.141", "115/12/10", "中華郵政公司", "1,000",
             "10,114,100", "0", "0", ""]
        ]
    })
}

async fn mount(server: &MockServer, route: &str, body: serde_json::Value) {
    Mock::given(method("GET"))
        .and(path(route))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(server)
        .await;
}

/// 掛上三個外部來源的 mock：公告（宏偉＋公債）、休市日表、興櫃行情。
///
/// 申購清單的快取是整個測試行程共用的，其他模組的測試（如資料 API handler）也用這份資料，
/// 不論哪個測試先填快取，內容都一樣。
pub(crate) async fn mount_mock_sources(twse: &MockServer, tpex: &MockServer) {
    mount(twse, "/rwd/zh/announcement/publicForm", public_form()).await;
    mount(
        twse,
        "/rwd/zh/holidaySchedule/holidaySchedule",
        serde_json::json!({"stat": "OK", "date": "", "queryYear": 115, "total": 1,
                           "data": [["2026-12-14", "測試休市", ""]]}),
    )
    .await;
    mount(
        tpex,
        "/openapi/v1/tpex_esb_latest_statistics",
        serde_json::json!([{"SecuritiesCompanyCode": "4565", "LatestPrice": "96.5",
                            "Average": "94.5", "PreviousAveragePrice": "93.58"}]),
    )
    .await;
}

#[tokio::test]
async fn load_merges_external_sources() {
    let twse = MockServer::start().await;
    let tpex = MockServer::start().await;
    mount_mock_sources(&twse, &tpex).await;

    let (twse_uri, tpex_uri) = (twse.uri(), tpex.uri());
    let origins = [
        ("https://www.twse.com.tw", twse_uri.as_str()),
        ("https://www.tpex.org.tw", tpex_uri.as_str()),
    ];
    let result = with_origins(&origins, load(day(12, 8), 30))
        .await
        .expect("三個來源都正常時應成功");

    assert_eq!(result.len(), 1, "公債不列入");
    let hongwei = &result[0];
    assert_eq!(hongwei.public.lead_underwriter, "中國信託");
    assert_eq!(hongwei.public.subscription_shares, Some(1000));
    assert!(!hongwei.public.offering_price_final);
    assert_eq!(hongwei.premium.map(|value| value.gap), Some(dec!(24.5)));
    assert_eq!(
        hongwei.refund_date,
        Some(day(12, 15)),
        "抽籤日 12/14 的次一營業日（休市日表只影響順延，12/15 不是休市日）"
    );

    // 快取期間內不再打外部來源：關掉 mock 後仍讀得到同一份結果。
    drop(twse);
    drop(tpex);
    let cached = load(day(12, 8), 30).await.expect("快取期間內應直接回傳");
    assert_eq!(cached, result);
}

#[tokio::test]
async fn fetch_sources_degrades_without_quotes_and_holidays() {
    let twse = MockServer::start().await;
    let tpex = MockServer::start().await;
    mount(&twse, "/rwd/zh/announcement/publicForm", public_form()).await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&tpex)
        .await;

    let (twse_uri, tpex_uri) = (twse.uri(), tpex.uri());
    let origins = [
        ("https://www.twse.com.tw", twse_uri.as_str()),
        ("https://www.tpex.org.tw", tpex_uri.as_str()),
    ];
    let sources = with_origins(&origins, fetch_sources(day(12, 8)))
        .await
        .expect("只有公告是必要來源");

    assert_eq!(sources.publics.len(), 2);
    assert!(
        sources.reference_prices.is_empty(),
        "興櫃行情失敗時沒有參考市價"
    );
}

#[tokio::test]
async fn fetch_sources_fails_without_public_form() {
    let twse = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&twse)
        .await;
    let twse_uri = twse.uri();
    let origins = [
        ("https://www.twse.com.tw", twse_uri.as_str()),
        ("https://www.tpex.org.tw", twse_uri.as_str()),
    ];

    let result = with_origins(&origins, fetch_sources(day(12, 8))).await;

    assert!(result.is_err(), "公告讀不到時整份清單失敗");
}

/// 連到真正的證交所與櫃買中心，印出今天的申購清單（手動檢查用）。
#[tokio::test]
#[ignore]
async fn live_fetch_sources() {
    dotenvy::dotenv().ok();
    let today = crate::core::util::datetime::today();
    let sources = fetch_sources(today).await.expect("外部來源可用");
    for offering in build(sources, today, 14) {
        println!(
            "{} {} {} 承銷 {:?} 參考 {:?} 溢價 {:?} 扣款 {:?} 抽籤 {:?} 還款 {:?} 撥券 {:?}",
            offering.public.stock_symbol,
            offering.public.stock_name,
            offering.status.label(),
            offering.public.offering_price,
            offering.reference_price,
            offering.premium,
            offering.payment_date,
            offering.public.drawing_date,
            offering.refund_date,
            offering.public.issue_date,
        );
    }
}
