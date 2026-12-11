//! 連續失敗的計數，讓每幾分鐘重試一次的工作只在「開始失敗」與「恢復」時各記一行日誌。
//!
//! 2026-12-10 資料庫停機 11.5 小時，通知對帳與路由刷新每 5 分鐘各記一行 warn，共 250 多行，蓋過其他問題。

use std::sync::atomic::{AtomicU32, Ordering};

/// 一項重複執行的工作目前連續失敗了幾次。
#[derive(Debug, Default)]
pub struct FailureStreak(AtomicU32);

impl FailureStreak {
    /// 從沒有失敗開始計數。
    #[must_use]
    pub const fn new() -> Self {
        Self(AtomicU32::new(0))
    }

    /// 記一次失敗；是這一段連續失敗的第一次時回傳 `true`（該記 warn），其餘記 debug 即可。
    pub fn fail(&self) -> bool {
        self.0.fetch_add(1, Ordering::Relaxed) == 0
    }

    /// 記一次成功，回傳之前連續失敗的次數；`0` 代表本來就正常。
    pub fn recover(&self) -> u32 {
        self.0.swap(0, Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests;
