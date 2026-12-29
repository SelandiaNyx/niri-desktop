//! Only synthetic language documents and private journals. No session,
//! system timezone, shell process or actual language settings are consulted.

use super::*;
use crate::system_ops::kdl_and_prefs::prefs_and_tz::tests::TempDir;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};

fn open(tmp: &TempDir) -> LanguageDocument {
    LanguageDocument::open_in(tmp.path()).unwrap()
}

#[test]
fn missing_file_is_a_read_only_default_then_creation_can_be_undone_once() {
    let tmp = TempDir::new("language-missing");
    let path = tmp.path().join(FILE);
    let initial = open(&tmp);
    assert!(!path.exists() && !tmp.path().join(HISTORY).exists());
    let edited = initial.set_locale(UiLocale::ZhCn, UiLocale::EnUs).unwrap();
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(edited.undo_preview(), Some(&LanguageConfigFile::default()));
    let before = fs::read(tmp.path().join(HISTORY).join(FILE).join("latest.json")).unwrap();
    let same = edited.set_locale(UiLocale::ZhCn, UiLocale::EnUs).unwrap();
    assert_eq!(
        before,
        fs::read(tmp.path().join(HISTORY).join(FILE).join("latest.json")).unwrap()
    );
    let restored = same.undo().unwrap();
    assert!(!path.exists());
    assert!(restored.undo_preview().is_none());
    assert!(same.undo().is_err());
    assert_eq!(restored.values(), initial.values());
}

#[test]
fn edit_and_undo_leave_extensions_session_clock_and_trivia_byte_exact() {
    let tmp = TempDir::new("language-extensions");
    let path = tmp.path().join(FILE);
    let text = concat!(
        " {\r\n",
        r#"  "future": {"v": 123456789123456789123456789}, "ui_langu\u0061ge" : "zh-Hans","#,
        "\r\n",
        r#"  "session_locale":"sr_RS.UTF-8@latin", "clock_timezone":"X/Inactive" }"#,
        "\r\n"
    );
    fs::write(&path, text).unwrap();
    let saved = open(&tmp)
        .set_locale(UiLocale::ZhCn, UiLocale::EnUs)
        .unwrap();
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        text.replace("zh-Hans", "en_US")
    );
    assert_eq!(saved.values().session_locale, "sr_RS.UTF-8@latin");
    open(&tmp).undo().unwrap();
    assert_eq!(fs::read_to_string(path).unwrap(), text);
}

#[test]
fn stale_documents_and_manual_changes_win_even_with_the_same_locale() {
    let tmp = TempDir::new("language-conflict");
    let path = tmp.path().join(FILE);
    let old = open(&tmp);
    fs::write(&path, "{\"future\": 4}").unwrap();
    assert!(
        matches!(old.set_locale(UiLocale::ZhCn, UiLocale::EnUs), Err(e) if e.kind() == ErrorKind::AlreadyExists)
    );
    let saved = open(&tmp)
        .set_locale(UiLocale::ZhCn, UiLocale::EnUs)
        .unwrap();
    fs::write(&path, "{\"future\": 5,\"ui_language\":\"en_US\"}").unwrap();
    assert!(saved.undo().is_err());
    assert!(open(&tmp).undo_preview().is_none());
    assert_eq!(
        fs::read_to_string(path).unwrap(),
        "{\"future\": 5,\"ui_language\":\"en_US\"}"
    );
}

#[test]
fn corrupt_unknown_duplicate_symlink_and_overflow_are_never_replaced() {
    let tmp = TempDir::new("language-broken");
    let path = tmp.path().join(FILE);
    for text in [
        "",
        "{",
        r#"{"clock_sync_system_tz":0}"#,
        r#"{"x":1,"\u0078":2}"#,
        "[]",
    ] {
        fs::write(&path, text).unwrap();
        assert!(LanguageDocument::open_in(tmp.path()).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
    }
    let max = format!("{{}}{}", " ".repeat(LIMIT - 2));
    fs::write(&path, &max).unwrap();
    assert!(
        matches!(open(&tmp).set_locale(UiLocale::ZhCn, UiLocale::EnUs), Err(e) if e.kind() == ErrorKind::FileTooLarge)
    );
    fs::remove_file(&path).unwrap();
    let external = tmp.path().join("external");
    fs::write(&external, "{}").unwrap();
    symlink(&external, &path).unwrap();
    assert!(LanguageDocument::open_in(tmp.path()).is_err());
    assert_eq!(fs::read_to_string(&external).unwrap(), "{}");
}

#[test]
fn swapped_receipt_does_not_authorize_unrelated_whole_file_undo() {
    let tmp = TempDir::new("language-swapped");
    let old = open(&tmp)
        .set_locale(UiLocale::ZhCn, UiLocale::EnUs)
        .unwrap();
    let path = tmp.path().join(HISTORY).join(FILE).join("latest.json");
    let mut receipt: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    receipt["original"] = serde_json::json!("{\"session_locale\":\"new\"}");
    fs::write(&path, serde_json::to_vec(&receipt).unwrap()).unwrap();
    assert!(old.undo().is_err());
    assert!(open(&tmp).undo_preview().is_none());
    assert_eq!(open(&tmp).values().ui_language, "en_US");
}

#[test]
fn raw_clock_patch_preserves_the_last_zone_when_syncing_and_rejects_controls() {
    let initial = r#"{ "id":123456789123456789, "clock_timezone":"Old/Zone" }"#;
    let first = render_clock(initial, &parse(initial).unwrap(), Some("New/Zone")).unwrap();
    assert_eq!(
        first,
        r#"{ "id":123456789123456789, "clock_timezone":"New/Zone","clock_sync_system_tz":false }"#
    );
    let sync = render_clock(&first, &parse(&first).unwrap(), None).unwrap();
    assert_eq!(sync, first.replace("false", "true"));
    let tmp = TempDir::new("clock-control");
    for invalid in ["\nUTC", "../escape", "UTC\t", "/absolute", ""] {
        assert!(
            matches!(open(&tmp).set_clock(None, Some(invalid)), Err(e) if e.kind() == ErrorKind::InvalidInput)
        );
    }
    assert!(!tmp.path().join(FILE).exists());
}

#[test]
fn first_start_only_creates_private_missing_directories_after_a_save() {
    let tmp = TempDir::new("language-first-run");
    let root = tmp.path().join(".local/state/niridesk");
    let empty = LanguageDocument::open_in(&root).unwrap();
    assert!(!tmp.path().join(".local").exists());
    let saved = empty.set_locale(UiLocale::ZhCn, UiLocale::EnUs).unwrap();
    assert_eq!(
        fs::metadata(&root).unwrap().permissions().mode() & 0o777,
        0o700
    );
    saved.undo().unwrap();
    assert!(!root.join(FILE).exists());
    let alias = tmp.path().join("alias");
    symlink(&root, &alias).unwrap();
    assert!(LanguageDocument::open_in(&alias.join("niridesk")).is_err());
    assert!(!root.join("niridesk").exists());
}

#[test]
fn changing_a_clock_retains_custom_data_and_undo_restores_exact_original_bytes() {
    let tmp = TempDir::new("language-clock");
    let path = tmp.path().join(FILE);
    let valid = |name: &str| matches!(name, "Old/Clock" | "New/Clock");
    let raw = "{\r\n \"session_locale\": \"sr_RS.UTF-8@latin\", \"clock_timezone\":\"Old/Clock\", \"extra\" : 1.0000 }\r\n";
    fs::write(&path, raw).unwrap();
    let doc = open(&tmp);
    assert!(
        doc.set_clock_with(Some("Old/Clock"), Some("New/Clock"), valid)
            .is_err()
    );
    let changed = doc.set_clock_with(None, Some("New/Clock"), valid).unwrap();
    assert_eq!(changed.values().clock_timezone, "New/Clock");
    assert!(!changed.values().clock_sync_system_tz);
    assert_eq!(changed.undo_preview().unwrap().clock_timezone, "Old/Clock");
    assert!(
        fs::read_to_string(&path)
            .unwrap()
            .contains("\"extra\" : 1.0000")
    );
    changed.undo().unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), raw);
    let changed = open(&tmp)
        .set_clock_with(None, Some("Old/Clock"), valid)
        .unwrap();
    let synced = changed
        .set_clock_with(Some("Old/Clock"), None, valid)
        .unwrap();
    assert!(synced.values().clock_sync_system_tz);
    assert_eq!(synced.values().clock_timezone, "Old/Clock");
    let restored = synced.undo().unwrap();
    assert_eq!(restored.values(), changed.values());
    assert!(restored.undo_preview().is_none());
}
