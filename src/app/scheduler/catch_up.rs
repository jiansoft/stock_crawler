//! 資料庫停機後補跑漏掉的排程。
//!
//! 2026-12-10 正式庫 06:45～18:20 連不上，二十多個排程失敗；恢復後只有收盤匯總與大盤指數會自動重跑，
//! 其餘（股利發放提醒、財務體質、ETF 淨值、持股填息通知……）當天就沒了。這裡記住因資料庫連不上而失敗的
//! 任務，每 5 分鐘的資料庫健康檢查一發現連得上，就依原本的執行順序補跑今天漏掉的那些。
//!
//! 只補跑排程清單標為 `catch_up` 的任務；跨日就丟棄（隔天同一個排程會自己跑）。任務之後自己成功過也不再補跑。
//! 紀錄只在行程記憶體，服務重啟後不補跑。

use std::sync::Mutex;

use anyhow::Result;
use jiff::civil::Date;
use tokio::task::JoinHandle;

use super::jobs::{self, JobDefinition};
use crate::{
    app::event,
    core::{alert, shutdown::BACKGROUND_OPERATIONS, util::datetime::today},
};

/// 錯誤訊息含其中之一就視為資料庫連不上（sqlx 的 `Io` 與 `PoolTimedOut`）。
const OUTAGE_MARKERS: [&str; 2] = [
    "error communicating with database",
    "pool timed out while waiting",
];

/// 因資料庫連不上而失敗、還沒補跑的任務與失敗日期；同一個任務只留最後一次。
#[derive(Debug, Default)]
struct Missed(Vec<(&'static str, Date)>);

impl Missed {
    /// 記下一次失敗；不是資料庫連不上造成的不記。
    fn note_failure(&mut self, name: &'static str, error: &str, today: Date) {
        if OUTAGE_MARKERS.iter().any(|marker| error.contains(marker)) {
            self.forget(name);
            self.0.push((name, today));
        }
    }

    /// 任務成功執行過，不必再補跑。
    fn forget(&mut self, name: &str) {
        self.0.retain(|(missed, _)| *missed != name);
    }

    /// 取出 `today` 漏掉的任務並清空紀錄，依 `definitions` 的順序，只含允許補跑的。
    fn take(&mut self, today: Date, definitions: Vec<JobDefinition>) -> Vec<JobDefinition> {
        let missed = std::mem::take(&mut self.0);
        definitions
            .into_iter()
            .filter(|job| job.catch_up && missed.contains(&(job.name, today)))
            .collect()
    }
}

/// 全程序的漏跑紀錄。
static MISSED: Mutex<Missed> = Mutex::new(Missed(Vec::new()));

/// 排程任務失敗時呼叫：資料庫連不上造成的記下來，等恢復後補跑。
pub(super) fn note_failure(name: &'static str, error: &str) {
    if let Ok(mut missed) = MISSED.lock() {
        missed.note_failure(name, error, today());
    }
}

/// 排程任務成功時呼叫：之前若有漏跑紀錄就清掉。
pub(super) fn note_success(name: &str) {
    if let Ok(mut missed) = MISSED.lock() {
        missed.forget(name);
    }
}

/// `name` 目前有沒有漏跑紀錄。
#[cfg(test)]
pub(super) fn is_missed(name: &str) -> bool {
    MISSED
        .lock()
        .is_ok_and(|missed| missed.0.iter().any(|(missed, _)| *missed == name))
}

/// 排程入口（每 5 分鐘）：探測資料庫，連得上就在背景補跑今天漏掉的任務。
///
/// # Errors
///
/// 不會回傳錯誤，見 [`event::db_health::execute`]。
pub(super) async fn check_database() -> Result<()> {
    event::db_health::execute().await?;
    if event::db_health::is_up() {
        let today = today();
        if let Ok(mut missed) = MISSED.lock() {
            drop(spawn_rerun(missed.take(today, jobs::definitions())));
        }
    }
    Ok(())
}

/// 在背景補跑 `due`；沒有要補跑的回 `None`。
///
/// 背景作業登記在 `spawn` 之前取得，關機時會等它結束。
fn spawn_rerun(due: Vec<JobDefinition>) -> Option<JoinHandle<()>> {
    if due.is_empty() {
        return None;
    }
    let guard = BACKGROUND_OPERATIONS.begin();
    Some(tokio::spawn(async move {
        let _guard = guard;
        rerun(&due).await;
    }))
}

/// 依序補跑，開始前通知一次；各任務的成敗由排程共用的流程記錄與告警，又因資料庫失敗時會再記一次漏跑。
async fn rerun(due: &[JobDefinition]) {
    let names: Vec<&str> = due.iter().map(|job| job.name).collect();
    let message = format!("依序補跑 {} 個：{}", names.len(), names.join("、"));
    tracing::info!("補跑停機期間漏掉的排程：{message}");
    alert::notify_system(
        alert::Topic::SystemDbHealth,
        "補跑停機期間漏掉的排程",
        &message,
    )
    .await;
    for job in due {
        match (job.create)() {
            Ok(job) => job.run().await,
            Err(why) => tracing::error!("補跑 [{}] 失敗，排程定義無效：{why:#}", job.name),
        }
    }
}

#[cfg(test)]
mod tests;
