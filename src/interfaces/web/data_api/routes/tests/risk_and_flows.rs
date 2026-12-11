//! 持股相關係數、月份季節性與法人買超均價 endpoints 的資料庫語意整合測試。

use super::support::{SEED_STOCK, SYMBOL, cleanup, get, pool_or_skip, seed};
use super::*;

/// 第二檔假代號（相關係數需要兩檔）。
const SECOND: &str = "79979DB";

/// 持股相關係數：兩檔持股以同一組報酬的正、反向種入，相關係數為 -1；
/// 沒有持股時統計欄位為 null；`days` 超出範圍回 422。
#[tokio::test]
#[cfg_attr(
    not(feature = "integration-tests"),
    ignore = "需要外部服務（PostgreSQL），請加 --features integration-tests 執行"
)]
async fn portfolio_correlation_endpoint_db_semantics() {
    const MEMBER: i64 = 979_791;
    let Some(pool) = pool_or_skip("portfolio_correlation_endpoint_db_semantics").await else {
        return;
    };
    let clean = || async {
        for sql in ["DELETE FROM stock_ownership_details WHERE member_id = $1"] {
            let _ = sqlx::query(sql).bind(MEMBER).execute(pool).await;
        }
        for sql in [
            r#"DELETE FROM "DailyQuotes" WHERE stock_symbol = $1"#,
            "DELETE FROM last_daily_quotes WHERE stock_symbol = $1",
        ] {
            let _ = sqlx::query(sql).bind(SECOND).execute(pool).await;
        }
        cleanup(pool).await;
    };
    clean().await;

    let path = format!("/api/v1/portfolio/correlation?member_id={MEMBER}&days=40");
    let (status, json) = get(&path).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert!(json["volatility_percent"].is_null(), "{json}");
    assert_eq!(json["observations"], 0);

    seed(pool, &[SEED_STOCK]).await;
    for (symbol, shares, sign) in [(SYMBOL, 3000_i64, 1), (SECOND, 1000, -1)] {
        sqlx::query("INSERT INTO stock_ownership_details (member_id, security_code, share_quantity, holding_cost) VALUES ($1, $2, $3, -1000)")
            .bind(MEMBER)
            .bind(symbol)
            .bind(shares)
            .execute(pool)
            .await
            .expect("種入持股");
        sqlx::query("INSERT INTO last_daily_quotes (date, stock_symbol, closing_price) VALUES ('2026-04-30', $1, 100)")
            .bind(symbol)
            .execute(pool)
            .await
            .expect("種入最新報價");
        // 2026-03-02 起 45 個平日，漲跌幅 ±1～3%。
        sqlx::query(r#"INSERT INTO "DailyQuotes" ("Date", stock_symbol, year, month, day, "ClosingPrice", "ChangeRange")
            SELECT d::date, $1, EXTRACT(YEAR FROM d)::int, EXTRACT(MONTH FROM d)::int, EXTRACT(DAY FROM d)::int, 100,
                   $2 * (CASE WHEN n % 3 = 0 THEN -1 ELSE 1 END) * (n % 3 + 1)
            FROM (SELECT d, row_number() OVER (ORDER BY d) AS n
                  FROM generate_series('2026-03-02'::date, '2026-05-15'::date, '1 day') d
                  WHERE EXTRACT(ISODOW FROM d) <= 5) days
            WHERE n <= 45"#)
            .bind(symbol)
            .bind(sign)
            .execute(pool)
            .await
            .expect("種入日線");
    }

    let (status, json) = get(&path).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["observations"], 40, "{json}");
    assert_eq!(json["average_correlation"], -1.0, "{json}");
    assert_eq!(json["holdings"][0]["stock_symbol"], SYMBOL);
    assert_eq!(json["holdings"][0]["weight_percent"], 75.0);
    assert_eq!(json["high_pairs"][0]["correlation"], -1.0);
    assert!(
        json["diversification_ratio"]
            .as_f64()
            .is_some_and(|ratio| ratio > 1.0),
        "{json}"
    );

    for days in [39, 501] {
        let (status, _) = get(&format!("/api/v1/portfolio/correlation?days={days}")).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{days}");
    }
    clean().await;
}

/// 月份季節性：個股以日漲跌幅逐月複利，上市當月不納入；股票不存在回 404、年數超出範圍回 422。
#[tokio::test]
#[cfg_attr(
    not(feature = "integration-tests"),
    ignore = "需要外部服務（PostgreSQL），請加 --features integration-tests 執行"
)]
async fn seasonality_endpoint_db_semantics() {
    let Some(pool) = pool_or_skip("seasonality_endpoint_db_semantics").await else {
        return;
    };
    cleanup(pool).await;
    seed(
        pool,
        &[
            SEED_STOCK,
            r#"INSERT INTO "DailyQuotes" ("Date", stock_symbol, year, month, day, "ClosingPrice", "ChangeRange")
               VALUES ('2025-02-20', $1, 2025, 2, 20, 100, 9),
                      ('2025-03-03', $1, 2025, 3, 3, 100, 10),
                      ('2025-03-04', $1, 2025, 3, 4, 100, 10),
                      ('2025-04-01', $1, 2025, 4, 1, 100, -5),
                      ('2026-03-02', $1, 2026, 3, 2, 100, 1)"#,
        ],
    )
    .await;

    let (status, json) = get(&format!(
        "/api/v1/market/seasonality?symbol={SYMBOL}&years=5"
    ))
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["basis"], "total");
    assert_eq!(json["from"], "2025-03", "{json}");
    let months = json["months"].as_array().expect("months 陣列");
    assert_eq!(months.len(), 2, "{json}");
    assert_eq!(months[0]["month"], 3);
    assert_eq!(months[0]["years"], 2);
    // 2025-03：1.1 × 1.1 − 1 = 21%；2026-03：1%。
    assert_eq!(months[0]["best"]["percent"], 21.0);
    assert_eq!(months[0]["median_percent"], 11.0);
    assert_eq!(months[1]["average_percent"], -5.0);

    let (status, json) = get("/api/v1/market/seasonality").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(
        (json["symbol"].clone(), json["basis"].clone()),
        ("TAIEX".into(), "price".into())
    );
    let (status, _) = get("/api/v1/market/seasonality?symbol=79979ZZ").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    for years in [0, 31] {
        let (status, _) = get(&format!("/api/v1/market/seasonality?years={years}")).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{years}");
    }
    cleanup(pool).await;
}

/// 法人買超均價：買超日以成交均價（成交金額 ÷ 股數）依張數加權；股票不存在回 404。
#[tokio::test]
#[cfg_attr(
    not(feature = "integration-tests"),
    ignore = "需要外部服務（PostgreSQL），請加 --features integration-tests 執行"
)]
async fn institutional_cost_endpoint_db_semantics() {
    let Some(pool) = pool_or_skip("institutional_cost_endpoint_db_semantics").await else {
        return;
    };
    let clean = || async {
        let _ = sqlx::query("DELETE FROM chip_daily WHERE stock_symbol = $1")
            .bind(SYMBOL)
            .execute(pool)
            .await;
        cleanup(pool).await;
    };
    clean().await;
    seed(pool, &[SEED_STOCK]).await;
    let path = format!("/api/v1/stocks/{SYMBOL}/institutional-cost");
    let (status, json) = get(&path).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["items"], serde_json::json!([]));

    seed(
        pool,
        &[
            r#"INSERT INTO chip_daily ("date", stock_symbol, foreign_net, trust_net, dealer_net)
               VALUES ('2026-04-29', $1, 1000000, -2000, 0), ('2026-04-30', $1, 3000000, NULL, 0)"#,
            r#"INSERT INTO "DailyQuotes" ("Date", stock_symbol, year, month, day, "ClosingPrice", "TradeValue", "TradingVolume")
               VALUES ('2026-04-29', $1, 2026, 4, 29, 100, 400000, 4000), ('2026-04-30', $1, 2026, 4, 30, 120, 1200000, 10000)"#,
            "INSERT INTO last_daily_quotes (date, stock_symbol, closing_price) VALUES ('2026-04-30', $1, 125)",
        ],
    )
    .await;
    let (status, json) = get(&path).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["date"], "2026-04-30");
    let foreign = &json["items"][0];
    assert_eq!(
        (
            foreign["investor"].clone(),
            foreign["window"].clone(),
            foreign["days"].clone()
        ),
        ("foreign".into(), 20.into(), 2.into())
    );
    // (100 × 1,000 張 + 120 × 3,000 張) ÷ 4,000 張 = 115。
    assert_eq!(foreign["buy_price"], 115.0);
    assert_eq!(foreign["net_lots"], 4000);
    let trust = &json["items"][4];
    assert_eq!(
        (trust["sell_lots"].clone(), trust["sell_price"].clone()),
        (2.into(), 100.0.into())
    );

    let (status, _) = get("/api/v1/stocks/79979ZZ/institutional-cost").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    clean().await;
}
