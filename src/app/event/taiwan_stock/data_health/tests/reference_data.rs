//! 加權指數缺口與季報欄位（每股淨值停在前一季、可補的 0 值）的檢查。

use super::*;

/// 加權指數：缺交易日列前五天與補跑指令、超過五天接「…」；沒有日線的指數列另列一行。
#[test]
fn index_gaps_list_days_and_backfill_hint() {
    let missing: Vec<Date> = (3..=9).map(day).collect();
    let snapshot = DataHealthSnapshot {
        index_missing_days: missing,
        index_orphan_days: vec![day(4)],
        ..healthy()
    };
    let checks = evaluate(&snapshot, day(4), day(10), Some(&[]));
    assert_eq!(
        problems_of(&checks, "加權指數"),
        [
            "7 個交易日沒有加權指數：2026-10-03、2026-10-04、2026-10-05、2026-10-06、2026-10-07…；請以 MANUAL_TAIWAN_STOCK_INDEX_DATE=2026-10-03 逐月跑 test_backfill_taiwan_stock_index",
            "1 天有加權指數、當天卻沒有任何日線：2026-10-04（多半是錯誤列，確認後刪除）",
        ]
    );
    assert!(
        problems_of(
            &evaluate(&healthy(), day(4), day(10), Some(&[])),
            "加權指數"
        )
        .is_empty()
    );
}

/// 季報欄位：兩種狀況各一行，最後附補跑指令；都沒有時不列。
#[test]
fn statement_field_gaps_point_to_repair_entry() {
    let snapshot = DataHealthSnapshot {
        lagging_book_values: 3,
        fillable_statement_zeros: 12,
        ..healthy()
    };
    assert_eq!(
        statement_field_problems(&snapshot),
        [
            "3 列季報每股淨值停在前一季（Yahoo 資產負債表不同）",
            "12 列季報稅後淨利率或每股淨值是 0、Yahoo 已有值",
            "請跑 test_repair_financial_statements_from_yahoo",
        ]
    );
    let only_zeros = DataHealthSnapshot {
        fillable_statement_zeros: 1,
        ..healthy()
    };
    assert_eq!(statement_field_problems(&only_zeros).len(), 2);
    assert!(statement_field_problems(&healthy()).is_empty());
}
