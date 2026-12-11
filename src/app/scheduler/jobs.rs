//! 台北時區的完整排程清單；名稱、cron 與建構函式放在同一個定義，避免註冊與測試脫節。
//!
//! 依時段分成子模組，每個子模組內依執行時間排序。
use anyhow::Result;

use crate::core::cron::CronJob;

/// 一個排程的固定中繼資料與不執行任務的建構函式。
pub(super) struct JobDefinition {
    pub(super) cron: &'static str,
    pub(super) name: &'static str,
    pub(super) create: fn() -> Result<CronJob>,
    /// 因資料庫停機失敗後，恢復時是否當天補跑（見 [`super::catch_up`]）。
    pub(super) catch_up: bool,
}

/// 將任務函式與固定中繼資料綁在一起：一般（`normal`）、停機恢復後補跑（`catch_up`）與靜默（`quiet`）。
///
/// `catch_up` 給「漏了當天就沒了、重跑安全」的任務：提醒與通知、每日寫入與重算。隔天會自己補上的
/// 大量採集（財報、營收、ISIN……）、綁定盤中時刻的監控與收盤匯總（另有 17:00 的完整性檢查）用 `normal`。
macro_rules! job {
    (normal, $cron:literal, $name:literal, $task:path $(,)?) => {
        job!(@define $cron, $name, $task, create_job, false)
    };
    (catch_up, $cron:literal, $name:literal, $task:path $(,)?) => {
        job!(@define $cron, $name, $task, create_job, true)
    };
    (quiet, $cron:literal, $name:literal, $task:path $(,)?) => {
        job!(@define $cron, $name, $task, create_quiet_job, false)
    };
    (@define $cron:literal, $name:literal, $task:path, $register:ident, $catch_up:literal) => {
        JobDefinition {
            cron: $cron,
            name: $name,
            create: || $crate::app::scheduler::$register($cron, $name, $task),
            catch_up: $catch_up,
        }
    };
}

mod evening;
mod monitoring;
mod overnight;
mod trading;
mod weekly;

/// 全部排程：盤前批次、開盤前後、盤後、週六、固定間隔監控；建構不觸發任何採集或通知。
pub(super) fn definitions() -> Vec<JobDefinition> {
    let groups = [
        overnight::definitions(),
        trading::definitions(),
        evening::definitions(),
        weekly::definitions(),
        monitoring::definitions(),
    ];
    groups.into_iter().flatten().collect()
}
