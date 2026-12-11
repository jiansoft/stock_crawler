//! 多策略週報的資料載入、去重與個別失敗降級測試。

use super::*;
use crate::app::event::taiwan_stock::strategy_alert::alert_strategies;
use crate::domain::strategy::StrategyPreset;
use anyhow::{Result, bail};
use async_trait::async_trait;
use jiff::civil::Date;
use jiff::civil::date;

/// 特定條件回測失敗，特定名稱結算失敗，其餘回固定持股與實盤累積。
struct Gateway;

#[async_trait]
impl StrategyGateway for Gateway {
    async fn latest_rebalance(&self, query: &str) -> Result<Option<StrategyRebalance>> {
        if query == "none" {
            return Ok(None);
        }
        if query == "bad" {
            bail!("backtest down");
        }
        Ok(Some(
            crate::app::event::taiwan_stock::strategy_alert::tests::rebalance(),
        ))
    }

    async fn settlement(&self, name: &str, date: Date) -> Result<Option<StrategySettlement>> {
        assert_eq!(date.to_string(), "2026-10-18");
        assert!(!name.is_empty(), "未命名策略也應使用換股紀錄的鍵");
        if name == "無結算" {
            bail!("settlement down");
        }
        let day = jiff::civil::date(2026, 10, 16);
        Ok(Some(StrategySettlement {
            start: day,
            end: day,
            strategy_return: Some(3.0),
            etf_return: Some(1.0),
            portfolio_return: Some(2.0),
            etf_weight: 50,
            tracked_from: day,
            periods: 2,
            cumulative_return: Some(5.5),
            etf_cumulative_return: Some(1.25),
        }))
    }
}

/// 回傳固定策略或模擬讀取失敗的倉儲，其他操作不參與週報。
struct Repository {
    fail: bool,
    presets: Vec<StrategyPreset>,
}

#[async_trait]
impl crate::domain::strategy::StrategyPresetRepository for Repository {
    async fn list(&self) -> Result<Vec<StrategyPreset>> {
        if self.fail {
            bail!("repository unavailable");
        }
        Ok(self.presets.clone())
    }
    async fn find(&self, _: &str) -> Result<Option<StrategyPreset>> {
        unreachable!()
    }
    async fn save(&self, _: &StrategyPreset) -> Result<()> {
        unreachable!()
    }
    async fn delete(&self, _: &str) -> Result<bool> {
        unreachable!()
    }
}

/// 倉儲與 gateway 失敗時保留策略優勢；沒有資料時回 None，環境策略仍可單獨執行。
#[tokio::test]
async fn section_sources_degrade_independently() {
    let _guard = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::DEBUG)
            .with_test_writer()
            .finish(),
    );
    let today = date(2026, 10, 17);
    let empty = Repository {
        fail: false,
        presets: Vec::new(),
    };
    assert!(
        load_section(
            &empty,
            Err(anyhow::anyhow!("missing gateway")),
            None,
            None,
            Vec::new(),
            today
        )
        .await
        .is_none()
    );
    let failed = Repository {
        fail: true,
        presets: Vec::new(),
    };
    let section = load_section(
        &failed,
        Ok(std::sync::Arc::new(Gateway)),
        Some("good".to_owned()),
        Some("環境策略".to_owned()),
        Vec::new(),
        today,
    )
    .await
    .unwrap();
    assert_eq!(section.positions[0].name, "環境策略");
    assert!(
        load_section(
            &empty,
            Ok(std::sync::Arc::new(Gateway)),
            Some("none".to_owned()),
            None,
            Vec::new(),
            today
        )
        .await
        .is_none()
    );
    let window = strategy_edge::EdgeWindow {
        from: today,
        to: today,
        offsets: 20,
        median_return: None,
        etf_median_return: None,
        beat_rate: None,
    };
    let edges = vec![EdgeRecord {
        name: "最佳組合".to_owned(),
        alert: true,
        checked: today,
        recent: window,
        full: None,
    }];
    let section = load_section(
        &empty,
        Err(anyhow::anyhow!("missing gateway")),
        Some("good".to_owned()),
        None,
        edges.clone(),
        today,
    )
    .await
    .unwrap();
    assert!(section.positions.is_empty());
    assert_eq!(lines(&section), strategy_edge::weekly_lines(&edges));
}

/// 整合驗證真正的倉儲及 Redis 膠水；只在隔離服務環境執行。
#[tokio::test]
#[cfg_attr(
    not(feature = "integration-tests"),
    ignore = "需要隔離 PostgreSQL 與 Redis"
)]
async fn section_entry_reads_real_sources() {
    let _ = strategy_section().await;
}

/// 具名與環境變數的條件相同只跑一次，回測與結算失敗各自降級。
#[tokio::test]
async fn named_strategies_deduplicate_and_degrade_independently() {
    let preset = |name: &str, query: &str| StrategyPreset {
        name: name.to_owned(),
        query: query.to_owned(),
        description: String::new(),
        alert: true,
    };
    let strategies = alert_strategies(
        vec![
            preset("最佳組合", "good"),
            preset("失敗", "bad"),
            preset("無結算", "other"),
        ],
        Some("good".to_owned()),
        None,
    );
    assert_eq!(strategies.len(), 3);
    let positions = load_positions(&Gateway, &strategies, date(2026, 10, 17)).await;
    assert_eq!(positions.len(), 2);
    assert_eq!(positions[0].name, "最佳組合");
    assert!(positions[0].settlement.is_some());
    assert!(positions[1].settlement.is_none());
    let rendered = lines(&StrategySection {
        positions,
        papers: Vec::new(),
        edges: Vec::new(),
    })
    .join("\n");
    assert!(rendered.contains("策略持股（最佳組合）"));
    assert!(rendered.contains("累積 +5.50%，0050 +1.25%"));
    assert!(rendered.contains("策略持股（無結算）"));
    assert!(!rendered.contains("策略持股（失敗）"));
}

/// 沒有任何策略時不呼叫閘道，仍能獨立保留優勢段。
#[tokio::test]
async fn no_strategies_load_no_positions() {
    assert!(
        load_positions(&Gateway, &[], date(2026, 10, 17))
            .await
            .is_empty()
    );
}

/// 未命名環境策略仍能讀取以 STRATEGY_ALERT_QUERY 為鍵的實盤紀錄。
#[tokio::test]
async fn unnamed_env_strategy_uses_record_key() {
    let strategies = alert_strategies(Vec::new(), Some("good".to_owned()), None);
    let positions = load_positions(&Gateway, &strategies, date(2026, 10, 17)).await;
    assert_eq!(positions.len(), 1);
    assert!(positions[0].name.is_empty());
    assert!(positions[0].settlement.is_some());
}

/// 紙上追蹤的策略不跑回測、只列換股紀錄的累積；結算失敗的不列。
#[tokio::test]
async fn paper_strategies_list_recorded_returns() {
    let preset = |name: &str| StrategyPreset {
        name: name.to_owned(),
        query: "bad".to_owned(),
        description: String::new(),
        alert: false,
    };
    let repository = Repository {
        fail: false,
        presets: vec![preset("費雪"), preset("無結算")],
    };
    let section = load_section(
        &repository,
        Ok(std::sync::Arc::new(Gateway)),
        None,
        None,
        Vec::new(),
        date(2026, 10, 17),
    )
    .await
    .expect("有紙上追蹤");
    assert!(section.positions.is_empty());
    assert_eq!(
        lines(&section),
        [
            "",
            "紙上追蹤累積（不通知，未扣成本）",
            "• 費雪：+5.50%（0050 +1.25%，2026-10-16 起 2 期）",
        ]
    );
}

/// 紙上追蹤依超額報酬由大到小，缺數字的排最後。
#[tokio::test]
async fn paper_strategies_sort_by_excess() {
    struct Ranked;

    #[async_trait]
    impl StrategyGateway for Ranked {
        async fn latest_rebalance(&self, _: &str) -> Result<Option<StrategyRebalance>> {
            unreachable!("紙上追蹤不跑回測")
        }

        async fn settlement(&self, name: &str, date: Date) -> Result<Option<StrategySettlement>> {
            let cumulative_return = match name {
                "沒紀錄" => return Ok(None),
                "缺數字" => None,
                "普通" => Some(1.0),
                _ => Some(9.0),
            };
            Ok(Some(StrategySettlement {
                start: date,
                end: date,
                strategy_return: None,
                etf_return: None,
                portfolio_return: None,
                etf_weight: 0,
                tracked_from: date,
                periods: 1,
                cumulative_return,
                etf_cumulative_return: Some(2.0),
            }))
        }
    }

    let strategies = ["缺數字", "普通", "沒紀錄", "最好"]
        .map(|name| TrackedStrategy {
            name: name.to_owned(),
            query: String::new(),
            alert: false,
        })
        .to_vec();
    let papers = load_papers(&Ranked, strategies, date(2026, 10, 17)).await;
    let names: Vec<&str> = papers.iter().map(|paper| paper.name.as_str()).collect();
    assert_eq!(names, ["最好", "普通", "缺數字"]);
}
