//! 行程內分聊天室排隊；等待某一聊天室的間隔時，不阻擋其他聊天室取得全域名額。

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;
use tokio::time::Instant;

/// 同一聊天室兩則訊息的最短間隔。
const CHAT_INTERVAL: Duration = Duration::from_secs(1);
/// 全域兩則訊息的最短間隔（每秒最多 25 則）。
const GLOBAL_INTERVAL: Duration = Duration::from_millis(40);
/// 群組在 [`GROUP_WINDOW`] 內最多幾則。Telegram 對群組另有每分鐘 20 則的上限，
/// 只靠一秒一則，連發 20 則以上就會收到 429（2026-12-07 09:02 開盤追蹤通知）。
const GROUP_LIMIT: usize = 20;
/// 群組上限的計算區間。
const GROUP_WINDOW: Duration = Duration::from_secs(60);

/// 單一聊天室的發送紀錄。
#[derive(Default)]
struct ChatState {
    /// 最近一次取得名額的時間。
    last: Option<Instant>,
    /// 群組最近 [`GROUP_LIMIT`] 次取得名額的時間，由舊到新；私訊不使用。
    recent: VecDeque<Instant>,
}

/// 每聊天室一秒一則、群組每分鐘 20 則，全域每 40 毫秒一則；被 429 的聊天室整段暫停。
#[derive(Default)]
pub(super) struct SendQueue {
    chats: Mutex<HashMap<i64, Arc<Mutex<ChatState>>>>,
    /// 各聊天室被 Telegram 要求暫停到什麼時候。
    cooldowns: Mutex<HashMap<i64, Instant>>,
    global: Mutex<Option<Instant>>,
}

impl SendQueue {
    /// 依聊天室 FIFO 等待，再取得全域名額；所有重送與切段也經過這裡。
    pub(super) async fn acquire(&self, chat_id: i64) {
        let chat = {
            let mut chats = self.chats.lock().await;
            // 只回收沒有等待者且已閒置五分鐘的鎖，避免大量歷史聊天室永久累積。
            if chats.len() > 1024 {
                chats.retain(|_, queue| {
                    Arc::strong_count(queue) > 1
                        || queue
                            .try_lock()
                            .map(|state| {
                                state
                                    .last
                                    .is_some_and(|at| at.elapsed() < Duration::from_secs(300))
                            })
                            .unwrap_or(true)
                });
            }
            Arc::clone(chats.entry(chat_id).or_default())
        };
        let mut state = chat.lock().await;
        wait_interval(state.last, CHAT_INTERVAL).await;
        // 群組與頻道的 chat_id 是負數。
        let is_group = chat_id < 0;
        if is_group && state.recent.len() >= GROUP_LIMIT {
            wait_interval(state.recent.pop_front(), GROUP_WINDOW).await;
        }
        // 等待期間可能又被延長（別的請求也收到 429），所以睡醒要再看一次。
        while let Some(until) = self.cooldown_until(chat_id).await {
            tokio::time::sleep_until(until).await;
        }
        let mut last_global = self.global.lock().await;
        wait_interval(*last_global, GLOBAL_INTERVAL).await;
        let now = Instant::now();
        *last_global = Some(now);
        state.last = Some(now);
        if is_group {
            state.recent.push_back(now);
        }
    }

    /// Telegram 回 429：這個聊天室在 `wait` 之後才能再送，排隊中的訊息一起等。
    pub(super) async fn pause(&self, chat_id: i64, wait: Duration) {
        let until = Instant::now() + wait;
        let mut cooldowns = self.cooldowns.lock().await;
        let current = cooldowns.entry(chat_id).or_insert(until);
        *current = (*current).max(until);
    }

    /// 尚未結束的暫停時間；已結束的順手移除。
    async fn cooldown_until(&self, chat_id: i64) -> Option<Instant> {
        let mut cooldowns = self.cooldowns.lock().await;
        let until = *cooldowns.get(&chat_id)?;
        if until <= Instant::now() {
            cooldowns.remove(&chat_id);
            return None;
        }
        Some(until)
    }
}

/// 已過間隔不需等待；使用 Tokio 時鐘，測試可直接推進時間。
async fn wait_interval(last: Option<Instant>, interval: Duration) {
    if let Some(last) = last {
        tokio::time::sleep_until(last + interval).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 單一聊天室一秒一則；不同聊天室只受 40ms 全域間隔限制。
    #[tokio::test(start_paused = true)]
    async fn per_chat_and_global_limits_are_independent() {
        let queue = SendQueue::default();
        let start = Instant::now();
        queue.acquire(1).await;
        queue.acquire(2).await;
        assert_eq!(start.elapsed(), Duration::from_millis(40));
        queue.acquire(1).await;
        assert_eq!(start.elapsed(), Duration::from_secs(1));
    }

    /// 第二則在聊天室 1 排隊時，聊天室 2 仍可先取得名額。
    #[tokio::test(start_paused = true)]
    async fn busy_chat_does_not_block_other_chats() {
        let queue = Arc::new(SendQueue::default());
        queue.acquire(1).await;
        let start = Instant::now();
        let busy = Arc::clone(&queue);
        let pending = tokio::spawn(async move {
            busy.acquire(1).await;
        });
        tokio::task::yield_now().await;
        queue.acquire(2).await;
        assert_eq!(start.elapsed(), Duration::from_millis(40));
        pending.await.expect("聊天室排隊");
        assert_eq!(start.elapsed(), Duration::from_secs(1));
    }

    /// 不同聊天室的第 26 則至少在一秒後開始送出。
    #[tokio::test(start_paused = true)]
    async fn twenty_six_messages_need_at_least_one_second() {
        let queue = SendQueue::default();
        let start = Instant::now();
        for id in 0..26 {
            queue.acquire(id).await;
        }
        assert_eq!(start.elapsed(), Duration::from_secs(1));
    }

    /// 收到 429 後，同聊天室的所有訊息都等到暫停結束；其他聊天室不受影響。
    #[tokio::test(start_paused = true)]
    async fn paused_chat_waits_without_blocking_others() {
        let queue = SendQueue::default();
        let start = Instant::now();
        queue.pause(-1, Duration::from_secs(38)).await;
        // 較短的暫停不會縮短已經排定的時間。
        queue.pause(-1, Duration::from_secs(5)).await;
        queue.acquire(2).await;
        assert_eq!(start.elapsed(), Duration::ZERO);
        queue.acquire(-1).await;
        assert_eq!(start.elapsed(), Duration::from_secs(38));
        queue.acquire(-1).await;
        assert_eq!(start.elapsed(), Duration::from_secs(39));
    }

    /// 排隊等待時暫停被延長，睡醒後要繼續等到新的時間。
    #[tokio::test(start_paused = true)]
    async fn extended_pause_is_respected_by_waiting_message() {
        let queue = Arc::new(SendQueue::default());
        let start = Instant::now();
        queue.pause(1, Duration::from_secs(5)).await;
        let waiting = Arc::clone(&queue);
        let pending = tokio::spawn(async move { waiting.acquire(1).await });
        tokio::time::sleep(Duration::from_secs(2)).await;
        queue.pause(1, Duration::from_secs(10)).await;
        pending.await.expect("排隊中的訊息");
        assert_eq!(start.elapsed(), Duration::from_secs(12));
    }

    /// 群組一分鐘最多 20 則，第 21 則等到第 1 則滿一分鐘；私訊只受一秒一則限制。
    #[tokio::test(start_paused = true)]
    async fn group_is_limited_to_twenty_messages_per_minute() {
        let queue = SendQueue::default();
        let start = Instant::now();
        for _ in 0..20 {
            queue.acquire(-1).await;
        }
        assert_eq!(start.elapsed(), Duration::from_secs(19));
        queue.acquire(-1).await;
        assert_eq!(start.elapsed(), Duration::from_secs(60));
        let start = Instant::now();
        for _ in 0..21 {
            queue.acquire(1).await;
        }
        assert_eq!(start.elapsed().as_secs(), 20);
    }
}
