//! 台股季度財報補欄位流程。
//!
//! 此模組負責找出指定季度中 `ROE`、`ROA` 或每股淨值為零的財報資料，
//! 再到 Yahoo 財經補抓對應欄位並回寫資料庫。
//!
//! 目標季度必須與季 EPS 主流程一致，因此同樣使用
//! [`crate::core::util::datetime::backfill_report_quarter_targets_for_listed_and_otc`]
//! 依上市/上櫃公司季報法定申報截止日與較保守的預抓視窗決定處理清單。

use crate::core::util::datetime::TaipeiDateTime;
use std::{collections::HashMap, future::Future};

use anyhow::Result;
use futures::StreamExt;
use rust_decimal::Decimal;

use crate::{
    app::backfill::acl::FinancialStatementAclMapper,
    app::backfill::financial_statement::update_roe_and_roa_for_zero_values,
    app::calculation,
    core::util::datetime::ReportQuarter,
    domain::financial::{entity::FinancialStatement, repository::FinancialRepository},
    infra::crawler::yahoo,
    infra::database::repository::financial::PgFinancialRepository,
};

/// 補齊最新應已公告季度財報中缺漏的 ROE、ROA 與每股淨值欄位。
///
/// 本流程會先找出正式季度與預抓季度中數值為零的財報，再逐筆到 Yahoo 財經
/// 抓取對應資料，回寫 `financial_statement` 後，重新同步 `stocks` 表上的
/// 最新一季/近四季數據，並觸發估值重算。
pub async fn execute() -> Result<()> {
    execute_at(TaipeiDateTime::now()).await
}

/// 以 `now` 決定目標季度的 [`execute`]；測試以固定的歷史日期執行。
async fn execute_at(now: TaipeiDateTime) -> Result<()> {
    let mut success_count = 0usize;
    // 記錄實際處理過的季度，流程結束後才派發通知事件。
    // 這個排程（04:00）跑在季 EPS 主流程（03:00）之後，補完 ROE/ROA 的資料才算完整，
    // 在這裡發事件，通知看到的才不是半套數字。
    let mut processed_quarters: Vec<ReportQuarter> = Vec::new();

    for target_report in
        crate::core::util::datetime::backfill_report_quarter_targets_for_listed_and_otc(now)
    {
        success_count += process_target_report(target_report).await?;
        processed_quarters.push(target_report);

        if let Err(why) = update_roe_and_roa_for_zero_values(Some(target_report.quarter)).await {
            tracing::error!("{:#?}", why);
        }
    }

    if success_count > 0 {
        // 實例化證券主檔倉儲，更新 EPS 與 ROE 數據
        let stock_repo = crate::infra::database::repository::stock::PgStockRepository::new();
        use crate::domain::registry::repository::StockRepository;
        stock_repo.update_eps_and_roe().await?;
        // 實例化系統設定領域倉儲，用來查詢價格估值日期設定
        let config_repo = crate::infra::database::repository::config::PgConfigRepository::new();
        use crate::domain::config::repository::ConfigRepository;

        // 取得價格估值日期 "estimate-date" 設定值
        let config_opt = config_repo.find_by_key("estimate-date").await?;
        let date = match config_opt {
            Some(cfg) => cfg.parse_val_as_date()?,
            None => {
                return Err(anyhow::anyhow!(
                    "無法在系統設定中找到 'estimate-date' 的設定值"
                ));
            }
        };
        // 計算便宜、合理、昂貴價的估算
        calculation::estimated_price::calculate_estimated_price(date).await?;
        tracing::info!("季度財報更新重新計算便宜、合理、昂貴價的估算結束");
    }

    dispatch_quarterly_financials_updated(&processed_quarters).await;

    Ok(())
}

/// 派發季報更新事件，供背景送出持股財報通知。
///
/// 事件只帶年度與季度，要通知哪些股票由 handler 依持股自行查詢。
/// 通知屬於旁路副作用，即使沒有任何持股命中也不影響本流程。
async fn dispatch_quarterly_financials_updated(processed_quarters: &[ReportQuarter]) {
    if processed_quarters.is_empty() {
        return;
    }

    let events: Vec<crate::domain::events::DomainEvent> = processed_quarters
        .iter()
        .map(
            |report| crate::domain::events::DomainEvent::QuarterlyFinancialsUpdated {
                year: report.year,
                quarter: report.quarter.to_string(),
                occurred_at: TaipeiDateTime::now(),
            },
        )
        .collect();

    crate::app::event::get_global_dispatcher()
        .dispatch_async(events)
        .await;
}

/// 補齊單一目標季度內缺漏的 Yahoo 財務欄位，再校正誤植成前一季的每股淨值與 EPS；
/// 回傳寫入的列數。
///
/// 使用 `futures::stream` 併發呼叫 Yahoo 財經爬取 Profile 資料，
/// 爬取完成後再一次批量 Upsert 入庫，大幅減少資料庫連線延遲，並降低 Yahoo 連線之 sequential 阻塞。
async fn process_target_report(target_report: ReportQuarter) -> Result<usize> {
    let financial_repo = PgFinancialRepository::new();

    // 找出該季度中 ROE 或 ROA 為 0 的財報清單
    let fss = financial_repo
        .fetch_roe_or_roa_equal_to_zero(Some(target_report.year), Some(target_report.quarter))
        .await?;
    let filled = fill_from_yahoo_profile(
        &financial_repo,
        target_report,
        fss,
        |stock_symbol| async move { yahoo::profile::visit(&stock_symbol).await },
    )
    .await?;
    let (repaired, zero_filled) = repair_recent_quarters(&financial_repo, target_report).await?;
    tracing::info!(
        "季報每股淨值／EPS 校正與補缺結束: report={}-{} repaired={repaired} zero_filled={zero_filled}",
        target_report.year,
        target_report.quarter
    );
    Ok(filled + usize::try_from(repaired + zero_filled)?)
}

/// 以 Yahoo 三大報表校正與補缺時往回處理的季數（含目標季）。
///
/// Yahoo 三大報表常比官方季報晚幾週到，只處理目標季時，晚到的季度就再也不會被校正或補值
/// （例如 6669 2025Q2 的每股淨值一直停在 Q1 的 532.13）。
const RECENT_REPAIR_QUARTERS: usize = 8;

/// 從目標季往回 [`RECENT_REPAIR_QUARTERS`] 季：校正停在前一季的每股淨值與 EPS、
/// 再補仍為 0 的欄位，回傳（校正列數, 補值列數）。
///
/// 由新到舊處理：連續幾季都停在同一個值時，較新的一季先比對到還沒校正的前一季才會命中。
async fn repair_recent_quarters(
    financial_repo: &PgFinancialRepository,
    target_report: ReportQuarter,
) -> Result<(u64, u64)> {
    let mut report = target_report;
    let mut repaired = 0;
    let mut zero_filled = 0;
    for _ in 0..RECENT_REPAIR_QUARTERS {
        repaired += financial_repo
            .repair_lagging_per_share(report.year, report.quarter)
            .await?;
        zero_filled += financial_repo
            .fill_zero_from_yahoo(report.year, Some(report.quarter))
            .await?;
        report = report.previous();
    }
    Ok((repaired, zero_filled))
}

/// 逐筆向 Yahoo 取 profile，批次寫回後記下成功快取。
///
/// `fetch` 是 Yahoo profile 的查詢函式，測試時換成假資料。
async fn fill_from_yahoo_profile<F, Fut>(
    financial_repo: &PgFinancialRepository,
    target_report: ReportQuarter,
    fss: Vec<FinancialStatement>,
    fetch: F,
) -> Result<usize>
where
    F: Fn(String) -> Fut,
    Fut: Future<Output = Result<yahoo::profile::Profile>>,
{
    let quarter = target_report.quarter.to_string();
    let candidates = fss.len();
    let fetch = &fetch;
    // 前一季的（每股淨值, EPS），用來辨識 Yahoo 只換了標題、數字還沒更新的情況。
    let previous = target_report.previous();
    let previous_values: HashMap<String, (Decimal, Decimal)> = financial_repo
        .fetch_quarterly_statements(previous.year, previous.quarter)
        .await?
        .into_iter()
        .map(|fs| {
            let values = (fs.net_asset_value_per_share, fs.earnings_per_share);
            (fs.security_code, values)
        })
        .collect();
    let previous_values = &previous_values;

    // 建立併發爬取的 async stream，並限制併發數量上限為 5
    let mut stream = futures::stream::iter(fss)
        .map(|fs| {
            let target_report: ReportQuarter = target_report;
            let quarter = quarter.clone();
            async move {
                let cache_key = format!(
                    "FinancialStatement:{}-{}-{}",
                    fs.security_code, fs.year, fs.quarter
                );
                let profile_skip_cache_key =
                    yahoo::profile::no_valid_data_cache_key(&fs.security_code);

                // 檢查 Redis 狀態，決定是否跳過（例如先前已處理過，或是已知無有效資料的股票）
                let is_jump = match crate::infra::nosql::redis::CLIENT
                    .get_bool(&cache_key)
                    .await
                {
                    Ok(val) => val,
                    Err(why) => {
                        tracing::error!("Redis error getting {}: {:?}", cache_key, why);
                        false
                    }
                };
                let is_profile_skip = match crate::infra::nosql::redis::CLIENT
                    .get_bool(&profile_skip_cache_key)
                    .await
                {
                    Ok(val) => val,
                    Err(why) => {
                        tracing::error!(
                            "Redis error getting {}: {:?}",
                            profile_skip_cache_key,
                            why
                        );
                        false
                    }
                };

                if is_jump || is_profile_skip {
                    return None;
                }

                // 呼叫 Yahoo API 抓取 Profile 資訊
                let profile = match fetch(fs.security_code.clone()).await {
                    Ok(profile) => profile,
                    Err(why) => {
                        // 查無有效資料或個股頁 404（已下市）都是預期狀況：寫入 Redis 排除快取避免重複查詢
                        if let Some(ttl) = yahoo::profile::skip_cache_ttl_seconds(&why) {
                            if let Err(cache_err) = crate::infra::nosql::redis::CLIENT
                                .set(&profile_skip_cache_key, true, ttl)
                                .await
                            {
                                tracing::error!(
                                    "Failed to cache yahoo::profile skip for {} because {:?}",
                                    fs.security_code,
                                    cache_err
                                );
                            }
                            tracing::warn!(
                                "Skip yahoo::profile::visit for {} for {} seconds because {}",
                                fs.security_code,
                                ttl,
                                why
                            );
                        } else {
                            tracing::error!(
                                "Failed to yahoo::profile::visit for {} because {}",
                                fs.security_code,
                                why
                            );
                        }
                        return None;
                    }
                };

                // Yahoo 還沒換到目標季（回的是上一季）時不寫入、也不設目標季的完成旗標，下次排程再試；
                // 以前照寫上一季並把目標季標成完成 7 天，目標季的 ROE／ROA 一週內都不會再補。
                if target_report.year != profile.year || quarter != profile.quarter {
                    tracing::info!(
                        "Yahoo profile 期別還沒更新，略過: 股票 {} 目標 {}-{} Yahoo {}-{}",
                        fs.security_code,
                        target_report.year,
                        quarter,
                        profile.year,
                        profile.quarter
                    );
                    return None;
                }

                // 標題已是目標季、每股淨值與 EPS 卻和前一季完全相同：Yahoo 的數字還沒更新，下次排程再試。
                let values = (
                    profile.net_asset_value_per_share,
                    profile.earnings_per_share,
                );
                if previous_values.get(&fs.security_code) == Some(&values) {
                    tracing::info!(
                        "Yahoo profile 每股淨值與 EPS 仍是前一季，略過: 股票 {} 目標 {}-{}",
                        fs.security_code,
                        target_report.year,
                        quarter
                    );
                    return None;
                }

                // 建立新的領域財報結構體
                let new_fs = FinancialStatementAclMapper::from_yahoo_profile(profile);
                Some((new_fs, cache_key))
            }
        })
        .buffer_unordered(5);

    let mut scraped_statements = Vec::new();
    let mut keys_to_cache = Vec::new();

    // 收集所有成功爬取的結果
    while let Some(res) = stream.next().await {
        if let Some((new_fs, cache_key)) = res {
            scraped_statements.push(new_fs);
            keys_to_cache.push(cache_key);
        }
    }

    let success_count = scraped_statements.len();

    // 如果有成功爬取的財報資料，執行批量 Upsert 寫入資料庫，並更新對應的 Redis 快取
    if !scraped_statements.is_empty() {
        // 批量寫入資料庫
        financial_repo
            .batch_save_financial_statements(&scraped_statements)
            .await?;
        let record_count = scraped_statements.len();
        tracing::debug!(
            "financial_statement batch_upsert executed successfully for {} records.",
            record_count
        );

        // 逐一更新 Redis 成功狀態快取
        for cache_key in keys_to_cache {
            if let Err(why) = crate::infra::nosql::redis::CLIENT
                .set(&cache_key, true, 60 * 60 * 24 * 7)
                .await
            {
                tracing::error!(
                    "Failed to set redis cache key {} because {:?}",
                    cache_key,
                    why
                );
            }
        }
    }

    tracing::info!(
        "Yahoo profile 補季報欄位結束: report={}-{quarter} candidates={candidates} updated={success_count}",
        target_report.year
    );

    Ok(success_count)
}

#[cfg(test)]
mod tests;
