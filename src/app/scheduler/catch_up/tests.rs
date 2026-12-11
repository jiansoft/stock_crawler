//! 停機補跑的測試：只記資料庫連不上的失敗、成功後不補跑、跨日丟棄、依排程順序補跑。

use std::sync::atomic::{AtomicU32, Ordering};

use jiff::civil::date;

use super::*;
use crate::core::cron::CronJob;

const OUTAGE: &str = "Failed to fetch\n\nCaused by:\n    0: error communicating with database: Host is unreachable (os error 113)";
const TODAY: Date = date(2026, 12, 10);

/// 建立只計數的測試任務。
fn job(name: &'static str, catch_up: bool, create: fn() -> Result<CronJob>) -> JobDefinition {
    JobDefinition {
        cron: "0 0 0 1 1 *",
        name,
        create,
        catch_up,
    }
}

fn noop() -> Result<CronJob> {
    CronJob::new("0 0 0 1 1 *", "測試", || async {})
}

fn names(jobs: &[JobDefinition]) -> Vec<&'static str> {
    jobs.iter().map(|job| job.name).collect()
}

/// 依排程順序取出今天漏掉的；不允許補跑的、成功過的、其他錯誤與前一天的都不含，取完就清空。
#[test]
fn takes_todays_missed_jobs_in_schedule_order() {
    let definitions = || {
        vec![
            job("早", true, noop),
            job("中", true, noop),
            job("晚", true, noop),
            job("昨天", true, noop),
            job("採集", false, noop),
        ]
    };
    let mut missed = Missed::default();
    missed.note_failure("昨天", OUTAGE, TODAY.yesterday().expect("合法日期"));
    missed.note_failure(
        "晚",
        "pool timed out while waiting for an open connection",
        TODAY,
    );
    missed.note_failure("早", OUTAGE, TODAY);
    missed.note_failure("早", OUTAGE, TODAY);
    missed.note_failure("採集", OUTAGE, TODAY);
    missed.note_failure("中", OUTAGE, TODAY);
    missed.forget("中");
    missed.note_failure("中", "HTTP request failed with status 404", TODAY);

    assert_eq!(names(&missed.take(TODAY, definitions())), ["早", "晚"]);
    assert!(missed.take(TODAY, definitions()).is_empty(), "取完就清空");
}

/// 補跑依序執行每個任務；定義無效的略過，不影響後面的。
#[tokio::test]
async fn rerun_executes_each_job() {
    static RUNS: AtomicU32 = AtomicU32::new(0);
    fn counting() -> Result<CronJob> {
        CronJob::new("0 0 0 1 1 *", "計數", || async {
            RUNS.fetch_add(1, Ordering::SeqCst);
        })
    }
    fn invalid() -> Result<CronJob> {
        CronJob::new("無效", "無效", || async {})
    }
    spawn_rerun(vec![
        job("一", true, counting),
        job("無效", true, invalid),
        job("二", true, counting),
    ])
    .expect("有要補跑的任務")
    .await
    .expect("補跑不應 panic");
    assert_eq!(RUNS.load(Ordering::SeqCst), 2);
}

/// 沒有漏跑時不啟動背景工作。
#[test]
fn spawn_rerun_without_missed_jobs() {
    assert!(spawn_rerun(Vec::new()).is_none());
}

/// 健康檢查入口不回錯誤。漏跑紀錄裡只有不允許補跑的任務，不會真的執行排程。
#[tokio::test]
async fn check_database_never_fails() {
    dotenvy::dotenv().ok();
    note_failure("取得每日收盤行情與報價", OUTAGE);
    check_database().await.expect("探測失敗只告警");
    note_success("取得每日收盤行情與報價");
}
