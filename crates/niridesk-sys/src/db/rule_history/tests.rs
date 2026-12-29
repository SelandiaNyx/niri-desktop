//! In-memory SQLite tests for revision conflicts, receipt integrity, storage
//! bounds, and rollback. No renderer, desktop session or persistent database.

use super::*;

fn row(id: &str) -> Row {
    (id.into(), format!(r#"{{"id":"{id}"}}"#))
}

#[test]
fn legacy_first_save_and_undo_stay_authoritative_even_when_empty() {
    let mut db = StateStore::open_in_memory().unwrap();
    let before = snapshot(&db).unwrap();
    assert!(before.current.legacy_allowed());
    let old = vec![row("one"), row("two")];
    let saved = commit(&mut db, &before, &old, Some(&[]), || Ok(())).unwrap();
    assert!(!saved.current.legacy_allowed());
    assert_eq!(saved.undo, Some(old.clone()));
    assert!(commit(&mut db, &before, &[], Some(&old), || Ok(())).is_err());
    let restored = commit(&mut db, &saved, &[], None, || unreachable!()).unwrap();
    assert_eq!(restored.current.rows, old);
    assert!(restored.undo.is_none());
    assert!(commit(&mut db, &saved, &[], None, || unreachable!()).is_err());
    db.seed_preview_notification_rules(&[]).unwrap();
    assert!(!current(&db).unwrap().legacy_allowed());
}

#[test]
fn current_and_previous_rows_are_bound_to_the_same_receipt() {
    for table in [Table::Active, Table::Previous] {
        let mut db = StateStore::open_in_memory().unwrap();
        let start = snapshot(&db).unwrap();
        let reviewed = commit(
            &mut db,
            &start,
            &[row("before")],
            Some(&[row("after")]),
            || Ok(()),
        )
        .unwrap();
        assert!(reviewed.undo.is_some());
        db.conn
            .execute(&format!("UPDATE {} SET rule_json='{{}}'", table.name()), [])
            .unwrap();
        assert!(snapshot(&db).unwrap().undo.is_none());
        assert!(commit(&mut db, &reviewed, &[], None, || unreachable!()).is_err());
        assert!(commit(&mut db, &reviewed, &[], Some(&[]), || unreachable!()).is_err());
    }
}

#[test]
fn database_failure_and_failed_readback_roll_back_all_three_tables() {
    for failure in [
        "SELECT RAISE(ABORT, 'fixture failure');",
        "UPDATE notification_rules SET rule_json='broken';",
    ] {
        let mut db = StateStore::open_in_memory().unwrap();
        let initial = snapshot(&db).unwrap();
        let first = commit(&mut db, &initial, &[row("a")], Some(&[row("b")]), || Ok(())).unwrap();
        db.conn.execute_batch(&format!(
            "CREATE TRIGGER fail_revision AFTER UPDATE ON notification_rule_revision BEGIN {failure} END;"
        )).unwrap();
        assert!(commit(&mut db, &first, &[], Some(&[row("c")]), || unreachable!()).is_err());
        assert!(snapshot(&db).unwrap() == first);
    }
}

#[test]
fn both_db_reads_reject_counts_bytes_and_ids_before_returning_rows() {
    let db = StateStore::open_in_memory().unwrap();
    for raw in [
        "a".repeat(ROW_LIMIT + 1),
        "中".repeat(ROW_LIMIT / 3 + 1),
        format!("{{}}\0{}", "a".repeat(ROW_LIMIT)),
    ] {
        db.conn
            .execute(
                "INSERT OR REPLACE INTO notification_rules VALUES ('a', 0, ?1)",
                [raw],
            )
            .unwrap();
        assert!(snapshot(&db).is_err());
        assert!(current(&db).is_err());
    }
    db.conn
        .execute("DELETE FROM notification_rules", [])
        .unwrap();
    for i in 0..=MAX_ROWS {
        db.conn
            .execute(
                "INSERT INTO notification_rules VALUES (?1, ?2, '{}')",
                params![format!("rule{i}"), i as i64],
            )
            .unwrap();
    }
    assert!(current(&db).is_err());
    assert!(validate(&[row("a"), row("a")]).is_err());
    assert!(validate(&[row("bad\u{202e}")]).is_err());
    assert!(validate(&[row(&"x".repeat(ID_LIMIT + 1))]).is_err());
}
