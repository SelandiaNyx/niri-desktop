//! Snapshot migration and conflict checks with private JSON fixtures and
//! private SQLite. No access to user state paths, GTK or shell IPC.

use super::*;
use crate::system_ops::notification_rules::{build_silence_app_rule, silence_app_in_store};
use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::sync::atomic::{AtomicU64, Ordering};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static ID: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "nd-rules-{}-{}",
            std::process::id(),
            ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        Self(dir)
    }
    fn path(&self) -> PathBuf {
        self.0.join("rules.json")
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn duplicated_extension_fields_never_collapse_on_a_structured_edit() {
    let mut store = StateStore::open_in_memory().unwrap();
    let raw = r#"{"id":"manual","name":"Manual","extra":1,"extra":2,"action":"show_normal"}"#;
    store
        .seed_preview_notification_rules(&[("manual".into(), raw.into())])
        .unwrap();
    let snapshot = NotificationRulesSnapshot::open(&store, None).unwrap();
    let mut rules = snapshot.rules().to_vec();
    rules[0].enabled = false;
    assert!(snapshot.save(&mut store, &rules).is_err());
    assert_eq!(store.load_notification_rule_rows().unwrap(), [raw]);
}

#[test]
fn independent_wal_connections_and_reopened_sessions_observe_one_revision() {
    let dir = Fixture::new();
    let path = dir.0.join("rules.db");
    let legacy = dir.path();
    let mut studio = StateStore::open_wal(&path).unwrap();
    let mut shell = StateStore::open_wal(&path).unwrap();
    let old = NotificationRulesSnapshot::open(&studio, Some(&legacy)).unwrap();
    assert!(!old.from_legacy_file());
    silence_app_in_store("chat", Some(&mut shell), Some(&legacy)).unwrap();
    assert!(
        matches!(old.save(&mut studio, &[]),Err(SystemOpsError::Io(e)) if e.kind() == ErrorKind::AlreadyExists)
    );
    let latest = NotificationRulesSnapshot::open(&studio, Some(&legacy)).unwrap();
    assert_eq!(latest.rules().len(), 1);
    assert_eq!(latest.undo_rules(), Some([].as_slice()));
    drop((studio, shell));
    let mut other = StateStore::open_wal(dir.0.join("other.db")).unwrap();
    assert!(
        matches!(old.save(&mut other, &[]),Err(SystemOpsError::Io(e)) if e.kind() == ErrorKind::AlreadyExists)
    );
    let mut reopened = StateStore::open_wal(&path).unwrap();
    assert!(latest.undo(&mut reopened).unwrap().rules().is_empty());
    let stale = build_silence_app_rule("legacy").unwrap();
    fs::write(&legacy, serde_json::to_vec(&[stale]).unwrap()).unwrap();
    drop(reopened);
    let final_store = StateStore::open_wal(&path).unwrap();
    assert!(
        NotificationRuleEngine::try_load(Some(&final_store), Some(&legacy))
            .unwrap()
            .rules()
            .is_empty()
    );
}

#[test]
fn a_manual_id_collision_and_an_unreadable_sibling_do_not_authorize_replacement() {
    let mut db = StateStore::open_in_memory().unwrap();
    let mut custom = build_silence_app_rule("chat").unwrap();
    custom.summary_regex = Some("user condition".into());
    let row = (custom.id.clone(), serde_json::to_string(&custom).unwrap());
    db.seed_preview_notification_rules(std::slice::from_ref(&row))
        .unwrap();
    assert!(silence_app_in_store("chat", Some(&mut db), None).is_err());
    assert_eq!(
        db.load_notification_rule_rows().unwrap(),
        std::slice::from_ref(&row.1)
    );
    db.seed_preview_notification_rules(&[row, ("broken".into(), "{".into())])
        .unwrap();
    let dir = Fixture::new();
    assert_eq!(
        NotificationRuleEngine::load(Some(&db), Some(&dir.path())).rules(),
        [custom]
    );
    assert!(NotificationRuleEngine::try_load(Some(&db), Some(&dir.path())).is_err());
    assert!(NotificationRulesSnapshot::open(&db, Some(&dir.path())).is_err());
}

#[test]
fn a_noop_initial_empty_save_seals_the_legacy_source_without_fake_undo() {
    let mut db = StateStore::open_in_memory().unwrap();
    let dir = Fixture::new();
    let path = dir.path();
    let initial = NotificationRulesSnapshot::open(&db, Some(&path)).unwrap();
    let saved = initial.save(&mut db, &[]).unwrap();
    assert_eq!(saved.undo_rules(), None);
    fs::write(&path, "[invalid").unwrap();
    assert!(
        NotificationRulesSnapshot::open(&db, Some(&path))
            .unwrap()
            .rules()
            .is_empty()
    );
}

#[test]
fn stale_json_never_replaces_authoritative_sql_and_no_save_rewrites_it() {
    let dir = Fixture::new();
    let path = dir.path();
    let mut store = StateStore::open_in_memory().unwrap();
    let old = build_silence_app_rule("old").unwrap();
    let active = build_silence_app_rule("active").unwrap();
    let denied = "[invalid";
    store
        .seed_preview_notification_rules(&[(
            active.id.clone(),
            serde_json::to_string(&active).unwrap(),
        )])
        .unwrap();
    fs::write(&path, denied).unwrap();
    let snapshot = NotificationRulesSnapshot::open(&store, Some(&path)).unwrap();
    assert_eq!(snapshot.rules(), std::slice::from_ref(&active));
    let cleared = snapshot.save(&mut store, &[]).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), denied);
    fs::write(&path, serde_json::to_vec(&[old]).unwrap()).unwrap();
    assert!(
        NotificationRuleEngine::try_load(Some(&store), Some(&path))
            .unwrap()
            .rules()
            .is_empty()
    );
    let restored = cleared.undo(&mut store).unwrap();
    assert_eq!(restored.rules(), &[active]);
    assert!(restored.undo_rules().is_none());
}

#[test]
fn legacy_import_is_reviewed_once_and_retains_opaque_unmodified_bytes() {
    let dir = Fixture::new();
    let path = dir.path();
    let mut store = StateStore::open_in_memory().unwrap();
    let first = r#"{ "id":"custom", "name":"Manual", "action":"show_normal","extra":{"precise":10000000000000000000123}}"#;
    let legacy = format!("[{first}]");
    fs::write(&path, &legacy).unwrap();
    let stale = NotificationRulesSnapshot::open(&store, Some(&path)).unwrap();
    fs::write(&path, "[]").unwrap();
    assert!(
        matches!(stale.save(&mut store,&[]),Err(SystemOpsError::Io(e)) if e.kind()==ErrorKind::AlreadyExists)
    );
    fs::write(&path, &legacy).unwrap();
    let snap = NotificationRulesSnapshot::open(&store, Some(&path)).unwrap();
    let mut rules = snap.rules().to_vec();
    rules.insert(0, build_silence_app_rule("chat").unwrap());
    let updated = snap.save(&mut store, &rules).unwrap();
    assert_eq!(store.load_notification_rule_rows().unwrap()[1], first);
    rules[1].enabled = false;
    let muted = updated.save(&mut store, &rules).unwrap();
    assert!(
        store.load_notification_rule_rows().unwrap()[1]
            .contains(r#"{"precise":10000000000000000000123}"#)
    );
    muted.undo(&mut store).unwrap();
    assert_eq!(store.load_notification_rule_rows().unwrap()[1], first);
    assert_eq!(fs::read_to_string(&path).unwrap(), legacy);
}

#[test]
fn shell_silence_invalidates_editor_and_is_itself_undoable() {
    let mut store = StateStore::open_in_memory().unwrap();
    let editor = NotificationRulesSnapshot::open(&store, None).unwrap();
    silence_app_in_store("chat", Some(&mut store), None).unwrap();
    assert!(
        matches!(editor.save(&mut store,&[]), Err(SystemOpsError::Io(e)) if e.kind() == ErrorKind::AlreadyExists)
    );
    let fresh = NotificationRulesSnapshot::open(&store, None).unwrap();
    assert_eq!(fresh.rules().len(), 1);
    assert_eq!(fresh.undo_rules(), Some([].as_slice()));
    silence_app_in_store("chat", Some(&mut store), None).unwrap();
    assert!(fresh.undo(&mut store).unwrap().rules().is_empty());
    assert!(fresh.undo(&mut store).is_err());
}

#[test]
fn unavailable_store_corrupt_sources_and_invalid_edits_cannot_clear_rules() {
    let dir = Fixture::new();
    let path = dir.path();
    let mut store = StateStore::open_in_memory().unwrap();
    fs::write(&path, "{").unwrap();
    assert!(silence_app_in_store("chat", None, Some(&path)).is_err());
    assert!(silence_app_in_store("chat", Some(&mut store), Some(&path)).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "{");
    let editor = NotificationRulesSnapshot::open(&store, None).unwrap();
    let valid = build_silence_app_rule("chat").unwrap();
    let mut bad = valid.clone();
    bad.app_name_regex = Some("(unclosed".into());
    assert!(editor.save(&mut store, &[bad]).is_err());
    assert!(editor.save(&mut store, &[valid.clone(), valid]).is_err());
    assert!(store.load_notification_rule_rows().unwrap().is_empty());
    store
        .seed_preview_notification_rules(&[("broken".into(), "{".into())])
        .unwrap();
    assert!(NotificationRuleEngine::try_load(Some(&store), None).is_err());
    assert!(silence_app_in_store("chat", Some(&mut store), Some(&path)).is_err());
    assert_eq!(store.load_notification_rule_rows().unwrap(), ["{"]);
}
