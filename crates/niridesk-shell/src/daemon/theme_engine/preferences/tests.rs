//! Pure JSON and private-directory fixtures for preference changes. Never
//! construct a daemon or read host settings. Verify queue coalescing, stale
//! fields, rejected paths and the single-file restoration record.

use std::fs;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, symlink};

use super::{Edits, Queue, document::persist};
use niridesk_ipc::{DockEdge, RailStyle};
use serde_json::Value;

use niridesk_sys::fs_safe::transaction::PrivateStage;

fn edge(from: DockEdge, to: DockEdge) -> Edits {
    let mut changes = Edits::appearance();
    changes.set("rail_edge", from, to);
    changes
}

#[test]
fn a_worker_holding_the_slot_never_stalls_the_ui_or_loses_the_successor() {
    let mut queue = Queue::default();
    let first = queue.offer(edge(DockEdge::Left, DockEdge::Top)).unwrap();
    let dir = PrivateStage::in_runtime("shell-prefs").unwrap();
    let mut worker = first.lock().unwrap();
    let next = queue.offer(edge(DockEdge::Top, DockEdge::Bottom)).unwrap();
    persist(dir.path(), worker.take().unwrap()).unwrap();
    drop(worker);
    persist(dir.path(), next.lock().unwrap().take().unwrap()).unwrap();
    let state: Value =
        serde_json::from_slice(&fs::read(dir.path().join("appearance.json")).unwrap()).unwrap();
    assert_eq!(state["rail_edge"], serde_json::json!(DockEdge::Bottom));
}

#[test]
fn edits_coalesce_before_worker_take_but_never_across_a_reload() {
    let mut queue = Queue::default();
    let first = queue.offer(edge(DockEdge::Left, DockEdge::Top)).unwrap();
    let mut next = edge(DockEdge::Top, DockEdge::Bottom);
    next.set(
        "rail_style",
        RailStyle::FloatingIslands,
        RailStyle::UnifiedSpine,
    );
    assert!(queue.offer(next).is_none());
    let token = queue.barrier();
    assert!(queue.reload.current(token));
    let second = queue
        .offer(edge(DockEdge::Bottom, DockEdge::Right))
        .unwrap();
    let patch = first.lock().unwrap().take().unwrap();
    let dir = PrivateStage::in_runtime("shell-prefs").unwrap();
    persist(dir.path(), patch).unwrap();
    let rendered = fs::read(dir.path().join("appearance.json")).unwrap();
    let value: Value = serde_json::from_slice(&rendered).unwrap();
    assert_eq!(value["rail_edge"], serde_json::json!(DockEdge::Bottom));
    assert_eq!(
        value["rail_style"],
        serde_json::json!(RailStyle::UnifiedSpine)
    );
    assert!(second.lock().unwrap().take().is_some());
    assert!(queue.offer(edge(DockEdge::Right, DockEdge::Top)).is_some());
    queue.barrier();
    assert!(!queue.reload.current(token));
}

#[test]
fn manual_keys_survive_and_external_edits_to_the_same_field_win() {
    let input =
        br#"{"clock_timezone":"Europe/Vienna","extra":{"number":12345678901234567890123456789}}"#;
    let mut language = Edits::language();
    language.set("ui_language", "zh_CN", "en_US");
    let dir = PrivateStage::in_runtime("shell-prefs").unwrap();
    let path = dir.path().join("language.json");
    fs::write(&path, input).unwrap();
    persist(dir.path(), language).unwrap();
    let out = fs::read(&path).unwrap();
    let displayed = String::from_utf8(out.clone()).unwrap();
    assert!(displayed.contains(r#"{"number":12345678901234567890123456789}"#));
    assert!(displayed.contains("Europe/Vienna"));
    let mut repeated = Edits::language();
    repeated.set("ui_language", "zh_CN", "en_US");
    persist(dir.path(), repeated).unwrap();
    assert_eq!(fs::read(path).unwrap(), out);
    persist(dir.path(), edge(DockEdge::Left, DockEdge::Right)).unwrap();
    assert_eq!(
        persist(dir.path(), edge(DockEdge::Left, DockEdge::Top))
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::AlreadyExists
    );
}

#[test]
fn damaged_json_wrong_types_and_duplicated_keys_do_not_fall_back_to_defaults() {
    for input in [
        "",
        "[]",
        "null",
        "{",
        r#"{"font":false}"#,
        r#"{"a":1,"a":2}"#,
    ] {
        let dir = PrivateStage::in_runtime("shell-prefs").unwrap();
        let path = dir.path().join("appearance.json");
        fs::write(&path, input).unwrap();
        assert!(persist(dir.path(), edge(DockEdge::Left, DockEdge::Top)).is_err());
        assert_eq!(fs::read_to_string(path).unwrap(), input);
    }
}

#[test]
fn receipt_distinguishes_initial_creation_and_idempotent_ipc() {
    let dir = PrivateStage::in_runtime("shell-prefs").unwrap();
    let path = dir.path().join("appearance.json");
    let receipt = dir.path().join("preference-history/appearance.json/latest.json");
    persist(dir.path(), edge(DockEdge::Left, DockEdge::Top)).unwrap();
    let first = fs::read(&path).unwrap();
    let old: Value = serde_json::from_slice(&fs::read(&receipt).unwrap()).unwrap();
    assert_eq!(old.get("original"), Some(&Value::Null));
    let stamp = fs::metadata(&path).unwrap().ino();
    assert!(
        old["installed"]
            .as_str()
            .is_some_and(niridesk_config::proof::is_token)
    );
    assert_eq!(fs::metadata(&receipt).unwrap().mode() & 0o777, 0o600);
    persist(dir.path(), edge(DockEdge::Left, DockEdge::Top)).unwrap();
    assert_eq!(stamp, fs::metadata(&path).unwrap().ino());
    assert_eq!(
        old,
        serde_json::from_slice::<Value>(&fs::read(&receipt).unwrap()).unwrap()
    );
    persist(dir.path(), edge(DockEdge::Top, DockEdge::Bottom)).unwrap();
    let new: Value = serde_json::from_slice(&fs::read(&receipt).unwrap()).unwrap();
    assert_eq!(new["original"], String::from_utf8(first).unwrap());
    assert_ne!(old["installed"], new["installed"]);
}

#[test]
fn shared_undo_is_bound_to_the_exact_installed_revision() {
    use niridesk_config::{history, proof};
    use niridesk_sys::fs_safe::{effective_uid, transaction::Directory};

    let fixture = PrivateStage::in_runtime("shell-prefs").unwrap();
    let uid = effective_uid();
    let root = Directory::open(fixture.path(), uid).unwrap();
    let file = "appearance.json";
    let path = fixture.path().join(file);
    let scope = proof::scope_key(file, &path);
    let version = || {
        proof::version(
            &scope,
            root.read(file.as_ref(), super::document::LIMIT)
                .unwrap()
                .as_ref(),
        )
    };
    persist(fixture.path(), edge(DockEdge::Left, DockEdge::Top)).unwrap();
    let journal =
        Directory::open(&fixture.path().join("preference-history/appearance.json"), uid).unwrap();
    let receipt = history::latest(&journal, &scope, uid, &version())
        .unwrap()
        .unwrap();
    assert_eq!(receipt.original(), None);
    let before = fs::read_to_string(&path).unwrap();
    persist(fixture.path(), edge(DockEdge::Top, DockEdge::Bottom)).unwrap();
    let receipt = history::latest(&journal, &scope, uid, &version())
        .unwrap()
        .unwrap();
    assert_eq!(receipt.original(), Some(before.as_str()));

    // A manual replacement with identical content is still a new document:
    // the old undo nonce must not authorize a write against its inode.
    let replacement = fixture.path().join("replacement");
    fs::copy(&path, &replacement).unwrap();
    fs::rename(&replacement, &path).unwrap();
    assert!(
        history::latest(&journal, &scope, uid, &version())
            .unwrap()
            .is_none()
    );
}

#[test]
fn symlinks_and_unowned_history_content_never_replace_a_preference() {
    let dir = PrivateStage::in_runtime("shell-prefs").unwrap();
    let path = dir.path().join("appearance.json");
    let other = dir.path().join("user.json");
    fs::write(&other, "{}").unwrap();
    symlink(&other, &path).unwrap();
    assert!(persist(dir.path(), edge(DockEdge::Left, DockEdge::Top)).is_err());
    assert_eq!(fs::read(&other).unwrap(), b"{}");
    fs::remove_file(&path).unwrap();
    let history = dir.path().join("preference-history");
    fs::DirBuilder::new().mode(0o700).create(&history).unwrap();
    fs::write(history.join("appearance.json"), b"unmanaged").unwrap();
    assert!(persist(dir.path(), edge(DockEdge::Left, DockEdge::Top)).is_err());
    assert!(!path.exists());
    assert_eq!(
        fs::read(history.join("appearance.json")).unwrap(),
        b"unmanaged"
    );
}

#[test]
fn malformed_visual_settings_are_rejected_and_optional_domains_are_isolated() {
    let dir = PrivateStage::in_runtime("shell-prefs").unwrap();
    let appearance = dir.path().join("appearance.json");
    let language = dir.path().join("language.json");
    let night = dir.path().join("night-light.json");
    let wallpaper = dir.path().join("wallpaper.json");
    for text in [
        "not json",
        "[]",
        r#"{"color_mode":"light","color_mode":"dark"}"#,
    ] {
        fs::write(&appearance, text).unwrap();
        assert!(super::Desktop::load(dir.path(), None).is_err());
    }
    fs::write(&language, "{").unwrap();
    fs::write(&night, r#"{"enabled":true,"kelvin":4300}"#).unwrap();
    fs::write(&wallpaper, "{").unwrap();
    fs::write(
        &appearance,
        r#"{"font":"A\u202eB","color_mode":"light","font_scale":10.0}"#,
    )
    .unwrap();
    let snapshot = super::Desktop::load(dir.path(), None).unwrap();
    assert_eq!(snapshot.app.color_mode, "light");
    assert_eq!(snapshot.app.font_scale, 1.35);
    assert_eq!(snapshot.projection.font, "AB");
    assert!(snapshot.language.is_none());
    assert!(snapshot.wallpaper.is_none());
    assert_eq!(snapshot.night.unwrap().kelvin, 4300);
    assert_eq!(fs::read(language).unwrap(), b"{");
}

#[test]
fn dropped_reload_reply_returns_an_explicit_failure() {
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    drop(super::Reply(Some(tx)));
    assert!(matches!(
        rx.try_recv().unwrap(),
        niridesk_ipc::DaemonResponse::Error {
            code: niridesk_ipc::ErrorCode::SubsystemUnavailable,
            ..
        }
    ));
}

#[test]
fn cli_then_read_only_reload_then_studio_undo_share_one_authority() {
    use super::LanguageTask;
    use niridesk_ipc::UiLocale::{EnUs, ZhCn};
    use niridesk_sys::LanguageDocument;

    let fixture = PrivateStage::in_runtime("shell-prefs").unwrap();
    let path = fixture.path().join("language.json");
    let raw = "{ \"ui_language\" : \"zh_CN\", \"extra\" : 123456789123456789123456789 }\r\n";
    fs::write(&path, raw).unwrap();
    let saved = LanguageTask::Locale(EnUs)
        .execute(fixture.path(), ZhCn, None)
        .unwrap();
    assert_eq!(saved.ui_language, "en_US");
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        raw.replace("zh_CN", "en_US")
    );
    let version = fs::metadata(&path).unwrap().ino();
    let receipt = LanguageDocument::open_in(fixture.path()).unwrap();
    fs::write(fixture.path().join("appearance.json"), "broken").unwrap();
    assert_eq!(
        LanguageTask::Reload
            .execute(fixture.path(), ZhCn, None)
            .unwrap(),
        saved
    );
    assert_eq!(fs::metadata(&path).unwrap().ino(), version);
    receipt.undo().unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), raw);
    assert_eq!(
        LanguageTask::Reload
            .execute(fixture.path(), EnUs, None)
            .unwrap()
            .ui_language,
        "zh_CN"
    );
}

#[test]
fn malformed_language_config_and_invalid_clock_never_publish_a_success() {
    use super::LanguageTask;
    use niridesk_ipc::UiLocale::{EnUs, ZhCn};

    let fixture = PrivateStage::in_runtime("shell-prefs").unwrap();
    let path = fixture.path().join("language.json");
    fs::write(&path, r#"{"key":true,"key":false}"#).unwrap();
    assert!(
        LanguageTask::Locale(EnUs)
            .execute(fixture.path(), ZhCn, None)
            .is_err()
    );
    assert!(
        LanguageTask::Reload
            .execute(fixture.path(), ZhCn, None)
            .is_err()
    );
    fs::write(&path, "{}").unwrap();
    let task = LanguageTask::Clock {
        sync_with_system: false,
        timezone: None,
    };
    assert!(task.execute(fixture.path(), ZhCn, None).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "{}");
}

#[test]
fn combined_theme_locale_patch_also_preserves_document_and_receipt() {
    let fixture = PrivateStage::in_runtime("shell-prefs").unwrap();
    let path = fixture.path().join("language.json");
    fs::write(&path, " { \"other\" : 1.0000 }\n").unwrap();
    let mut edits = Edits::language();
    edits.set("ui_language", "zh_CN", "en_US");
    persist(fixture.path(), edits).unwrap();
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        " { \"other\" : 1.0000,\"ui_language\":\"en_US\" }\n"
    );
    niridesk_sys::LanguageDocument::open_in(fixture.path())
        .unwrap()
        .undo()
        .unwrap();
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        " { \"other\" : 1.0000 }\n"
    );
}

#[test]
fn a_later_failed_request_never_suppresses_an_earlier_verified_language_save() {
    let mut queue = Queue::default();
    let first = queue.clock.advance();
    let _rejected = queue.clock.advance();
    assert!(queue.accept_clock(first));
    let newer = queue.clock.advance();
    assert!(queue.accept_clock(newer));
    assert!(!queue.accept_clock(first));
    assert!(!queue.accept_clock(newer));
}

#[test]
fn queued_transition_keeps_a_separate_manual_successor_when_plan_is_disabled() {
    use niridesk_sys::{DayNightDocument, DayNightMode, DayNightSettings};
    let dir = PrivateStage::in_runtime("shell-prefs").unwrap();
    let active = DayNightDocument::open_in(dir.path())
        .unwrap()
        .save(DayNightSettings {
            mode: DayNightMode::FixedClock,
            ..Default::default()
        })
        .unwrap();
    let mut automatic = Edits::appearance();
    automatic.schedule = Some(active.revision());
    automatic.set("color_mode", "dark", "light");
    let mut manual = Edits::appearance();
    manual.set("color_mode", "light", "dark");
    manual.set("font_size", 11u32, 12u32);
    let mut queue = Queue::default();
    let first = queue.offer(automatic).unwrap();
    let next = queue.offer(manual).unwrap();
    active.save(DayNightSettings::default()).unwrap();
    assert!(persist(dir.path(), first.lock().unwrap().take().unwrap()).is_err());
    assert!(!dir.path().join("appearance.json").exists());
    let later = next.lock().unwrap().take().unwrap();
    assert!(later.schedule.is_none());
    assert_eq!(later.appearance_fields().unwrap().len(), 2);
}
