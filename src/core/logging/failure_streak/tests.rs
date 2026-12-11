//! 連續失敗計數的測試。

use super::*;

/// 只有一段失敗的第一次回 `true`；恢復時回報失敗次數並重新起算。
#[test]
fn only_first_failure_of_a_streak_is_reported() {
    let streak = FailureStreak::new();
    assert_eq!(streak.recover(), 0, "還沒失敗過");
    assert!(streak.fail());
    assert!(!streak.fail());
    assert!(!streak.fail());
    assert_eq!(streak.recover(), 3);
    assert_eq!(streak.recover(), 0);
    assert!(streak.fail(), "恢復後再失敗是新的一段");
}
