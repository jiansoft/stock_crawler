use crate::core::util::datetime::today;
use std::collections::HashMap;
use std::fmt::Write;

use anyhow::Result;
use rust_decimal::Decimal;

use crate::domain::quote::repository::QuoteRepository;
// 通知走 core::alert（port），跳脫工具走 core::util::text——
// app 層不 import interfaces::bot，維持「外層依賴內層」的合法方向。
use crate::app::calculation::public_offering;
use crate::infra::crawler::tpex::emerging_quote;
use crate::{
    core::alert,
    core::declare,
    core::util::{map::Keyable, text},
    infra::database::repository::quote::PgQuoteRepository,
};

/// 提醒目前可公開申購的股票。
pub async fn execute() -> Result<()> {
    let ps = crate::infra::crawler::twse::public::visit().await?;
    let mut msg = String::with_capacity(2048);
    let now = today();
    let mut emerging_prices: Option<HashMap<String, Decimal>> = None;

    for stock in ps {
        if stock.market == "中央登錄公債" {
            continue;
        }

        if let (Some(start), Some(end)) = (stock.offering_start_date, stock.offering_end_date)
            && now >= start
            && now <= end
        {
            let cache_key = stock.key_with_prefix();
            let is_jump = crate::infra::nosql::redis::CLIENT
                .get_bool(&cache_key)
                .await?;

            if is_jump {
                continue;
            }

            // 實例化報價倉儲，並獲取個股最新收盤價（封裝雙層快取策略）；
            // 興櫃股資料庫沒有報價，改用櫃買中心的興櫃最新成交價（整次只抓一次）。
            let quote_repo = PgQuoteRepository::new();
            let db_price = quote_repo
                .fetch_last_quote(&stock.stock_symbol)
                .await?
                .map(|last_quote| last_quote.closing_price)
                .filter(|price| *price > Decimal::ZERO);
            let reference_price = match db_price {
                Some(price) => Some(price),
                None => emerging_price(&mut emerging_prices, &stock.stock_symbol).await,
            };
            let last_price = reference_price.map_or_else(
                || String::from(" - "),
                |price| price.normalize().to_string(),
            );
            let offering_price = stock.offering_price.unwrap_or(Decimal::ZERO);
            let price_change =
                calculate_price_change(offering_price, reference_price.unwrap_or(Decimal::ZERO));
            let _ = writeln!(
                &mut msg,
                "{stock_symbol} {stock_name} 起迄日︰{start}~{end} 承銷價︰{offering_price} 參考價︰{last_price} {price_change}發行市場:{market}",
                market = stock.market.clone(),
                stock_symbol = stock.stock_symbol,
                stock_name = stock.stock_name,
                start = start,
                end = end,
                offering_price = offering_price,
                last_price = last_price,
                price_change = price_change,
            );
            let mut duration = end.duration_since(now).as_secs() as usize;

            if duration == 0 {
                duration = declare::ONE_DAYS_IN_SECONDS;
            }

            crate::infra::nosql::redis::CLIENT
                .set(cache_key, true, duration)
                .await?;
        }
    }

    if !msg.is_empty() {
        // 整段訊息為動態內容（含日期、價格的小數點），送出前統一做 MarkdownV2 跳脫。
        let to_bot_msg = text::escape_markdown_v2(format!("{now} 可以申購的股票如下︰\n{msg}"));
        alert::notify_market(alert::Topic::MarketPublicOffering, &to_bot_msg).await;
        return Ok(());
    }

    Ok(())
}

/// 興櫃最新成交價；第一次需要時才向櫃買中心抓取，讀不到時視為沒有參考價。
async fn emerging_price(
    cache: &mut Option<HashMap<String, Decimal>>,
    symbol: &str,
) -> Option<Decimal> {
    if cache.is_none() {
        let prices = match emerging_quote::visit().await {
            Ok(quotes) => quotes
                .into_iter()
                .map(|quote| (quote.stock_symbol, quote.price))
                .collect(),
            Err(why) => {
                tracing::warn!("興櫃行情讀取失敗，申購提醒沒有興櫃參考價: {why:#}");
                HashMap::new()
            }
        };
        *cache = Some(prices);
    }
    cache.as_ref()?.get(symbol).copied()
}

/// 計算參考價與承銷價之間的價差與報酬率（分母是承銷價，與券商申購頁相同）。
fn calculate_price_change(offering_price: Decimal, last_price: Decimal) -> String {
    match public_offering::premium(Some(offering_price), Some(last_price)) {
        Some(premium) => format!(
            "價差︰{gap} ({percent}%) ",
            gap = premium.gap,
            percent = premium.percent
        ),
        None => String::from(" - "),
    }
}

#[cfg(test)]
mod tests;
