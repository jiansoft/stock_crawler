use crate::core::util::datetime::TaipeiDateTime;
use anyhow::Result;
use jiff::civil::Date;

use crate::app::backfill::acl::IndexAclMapper;
use crate::app::event::handlers::get_global_dispatcher;
use crate::domain::events::DomainEvent;
use crate::domain::market_index::repository::MarketIndexRepository;
use crate::infra::database::repository::market_index::PgMarketIndexRepository;
use crate::{infra::cache::SHARE, infra::crawler::twse};

pub async fn execute() -> Result<()> {
    let tai_ex =
        twse::taiwan_capitalization_weighted_stock_index::visit(TaipeiDateTime::now()).await?;
    if tai_ex.stat.to_uppercase() != "OK" {
        tracing::warn!("抓取加權股價指數 Finish taiex.Stat is not ok");
        return Ok(());
    }

    if let Some(data) = tai_ex.data {
        for item in data {
            let cmd = match IndexAclMapper::from_strings(&item) {
                Some(c) => c,
                None => continue,
            };

            let key = format!("{}-TAIEX", cmd.date);
            if SHARE.get_stock_index(&key).is_some() {
                continue;
            }

            let index_entity = IndexAclMapper::from_command(&cmd);
            let index_repo = PgMarketIndexRepository::new();

            match index_repo.save(&index_entity).await {
                Ok(_) => {
                    tracing::info!("index add {:?}", index_entity);

                    // 派發領域事件以發送 Telegram 通知
                    let event = DomainEvent::StockIndexUpdated {
                        date: cmd.date,
                        index: cmd.index,
                        change: cmd.change,
                        occurred_at: TaipeiDateTime::now(),
                    };
                    get_global_dispatcher().dispatch_async(vec![event]).await;

                    SHARE.set_stock_index(key, index_entity).await;
                }
                Err(why) => {
                    tracing::error!(
                        "Failed to index.upsert({:#?}) because {:?}",
                        index_entity,
                        why
                    );
                }
            }
        }
    }

    Ok(())
}

/// 依指定日期調用 TWSE API 回補該日的台股加權指數。
///
/// TWSE API 會回傳整個月份的資料，但此函式只會 upsert 與 `date` 完全相符的那一筆。
///
/// 與 [`execute`] 的差異：
/// 1. 使用呼叫端傳入的 `date` 查詢 TWSE。
/// 2. 只寫入指定日期的資料，忽略同月份其他交易日。
/// 3. 跳過 `SHARE` 快取檢查，確保資料一定會 upsert 到資料庫。
/// 4. 不發送 Telegram 通知，避免歷史回補產生誤導訊息。
///
/// 回傳成功 upsert 的資料筆數（0 或 1）。
pub async fn execute_for_date(date: Date) -> Result<usize> {
    // 將 Date 轉成 TaipeiDateTime，TWSE API 只看日期中的年月部分。
    let datetime = TaipeiDateTime::from_datetime(date.at(12, 0, 0, 0))
        .unwrap_or_else(|_| TaipeiDateTime::now());

    let tai_ex = twse::taiwan_capitalization_weighted_stock_index::visit(datetime).await?;
    if tai_ex.stat.to_uppercase() != "OK" {
        tracing::warn!("抓取加權股價指數 (date={date}) Finish taiex.Stat is not ok");
        return Ok(0);
    }

    Ok(upsert_for_date(tai_ex.data, date).await)
}

/// 依指定日期調用 TWSE API，回補該月份所有交易日的台股加權指數（手動補整月缺口用）。
///
/// 與 [`execute_for_date`] 相同：跳過 `SHARE` 快取檢查、不發送 Telegram 通知；
/// 差別是寫入 TWSE 回傳的整月資料（只取與 `date` 同年同月的列）。
///
/// 回傳成功 upsert 的資料筆數。
///
/// # Errors
/// 連線或回應解析失敗時回傳錯誤；`stat` 不是 OK（例如查無資料）時回傳 0。
pub async fn execute_for_month(date: Date) -> Result<usize> {
    let datetime = TaipeiDateTime::from_datetime(date.at(12, 0, 0, 0))
        .unwrap_or_else(|_| TaipeiDateTime::now());

    let tai_ex = twse::taiwan_capitalization_weighted_stock_index::visit(datetime).await?;
    if tai_ex.stat.to_uppercase() != "OK" {
        tracing::warn!("抓取加權股價指數 (month={date}) Finish taiex.Stat is not ok");
        return Ok(0);
    }

    Ok(upsert_where(tai_ex.data, |day| {
        day.year() == date.year() && day.month() == date.month()
    })
    .await)
}

/// 從 TWSE 整月資料中挑出與 `date` 相符的那一筆寫入資料庫並更新快取；回傳寫入筆數（0 或 1）。
///
/// 格式不符的資料列略過；單筆寫入失敗只記錄錯誤。
async fn upsert_for_date(data: Option<Vec<Vec<String>>>, date: Date) -> usize {
    upsert_where(data, |day| day == date).await
}

/// 把 TWSE 整月資料中日期符合 `keep` 的列寫入資料庫並更新快取；回傳寫入筆數。
///
/// 格式不符的資料列略過；單筆寫入失敗只記錄錯誤。
async fn upsert_where(data: Option<Vec<Vec<String>>>, keep: impl Fn(Date) -> bool) -> usize {
    let mut upserted_count: usize = 0;

    if let Some(data) = data {
        for item in data {
            let cmd = match IndexAclMapper::from_strings(&item) {
                Some(c) => c,
                None => continue,
            };

            if !keep(cmd.date) {
                continue;
            }

            let index_entity = IndexAclMapper::from_command(&cmd);
            let index_repo = PgMarketIndexRepository::new();

            match index_repo.save(&index_entity).await {
                Ok(_) => {
                    tracing::info!("index upsert (backfill) {:?}", index_entity);
                    let key = format!("{}-TAIEX", index_entity.date);
                    SHARE.set_stock_index(key, index_entity).await;
                    upserted_count += 1;
                }
                Err(why) => {
                    tracing::error!(
                        "Failed to index.upsert({:#?}) because {:?}",
                        index_entity,
                        why
                    );
                }
            }
        }
    }

    upserted_count
}

#[cfg(test)]
mod tests;
