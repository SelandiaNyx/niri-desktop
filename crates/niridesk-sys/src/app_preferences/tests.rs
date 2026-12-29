//! Isolated application preference transactions. No live XDG settings, hardware,
//! privilege changes or subprocesses. Exercise real filesystem permissions and CAS.

use std::fs;
use std::os::unix::fs::{MetadataExt, symlink};

use super::history;
use crate::json_document::Object;
use super::*;
use crate::fs_safe::sockets::SocketWorkspace;
use crate::managed_file::{DirectoryLock, open_dir};

#[test]
fn create_undo_redo_from_empty_state() {
    let workspace = SocketWorkspace::new().unwrap();
    let state = workspace.path().join("app settings");
    let previous = AppPreference::Cpu(Vec::new());
    let selected = AppPreference::Cpu(vec![2, 7]);
    let read = || inspect_app_preference(&state, "mail.desktop", PreferenceKind::Cpu).unwrap();
    assert_eq!(read().value, previous);
    assert!(!state.exists());
    let result = save_app_preference(
        &state,
        "mail.desktop",
        Some(&previous),
        &AppPreference::Cpu(vec![7, 2, 7]),
    )
    .unwrap();
    assert_eq!(result.value, selected);
    assert!(result.changed);
    assert_eq!(read().history, UndoStatus::Undo);
    let undo = undo_app_preference(&state, "mail.desktop", &selected).unwrap();
    assert_eq!(undo.value, previous);
    assert!(!state.join(PreferenceKind::Cpu.filename()).exists());
    assert_eq!(read().history, UndoStatus::Redo);
    assert_eq!(
        undo_app_preference(&state, "mail.desktop", &previous)
            .unwrap()
            .value,
        selected
    );
    assert_eq!(read().history, UndoStatus::Undo);
}

#[test]
fn legacy_gpu_reset_and_undo_preserve_key_spelling_order_whitespace_and_opaque_numbers() {
    for raw in [
        "{\r\n \"\\u0061\" : \"discrete\", \"b\" : {\"n\":12345678901234567890123456789}\r\n}\r\n",
        r#"{"b":{"other":-0.1234500},  "a":"dgpu","c" : false}"#,
        r#"{"b":{} , "a" : {"mode":"xe","updated_at_ms":0}  }"#,
        "{\n  \"a\":\"arc\"  \n}\n",
    ] {
        let ws = SocketWorkspace::new().unwrap();
        let path = ws.path().join(PreferenceKind::Gpu.filename());
        fs::write(&path, raw).unwrap();
        let clear = AppPreference::Gpu(GpuLaunchMode::Auto);
        let old = AppPreference::Gpu(GpuLaunchMode::Dgpu);
        let result = save_app_preference(ws.path(), "a", Some(&old), &clear).unwrap();
        assert!(result.changed);
        let cleared = fs::read_to_string(&path).unwrap();
        assert_eq!(Object::parse(&cleared, 10).unwrap().get("a"), None);
        let restored = undo_app_preference(ws.path(), "a", &clear).unwrap();
        assert_eq!(restored.value, old);
        assert_eq!(fs::read_to_string(&path).unwrap(), raw);
        assert_eq!(
            undo_app_preference(ws.path(), "a", &old).unwrap().value,
            clear
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), cleared);
    }
}

#[test]
fn stale_same_app_is_rejected_but_unrelated_edits_and_family_changes_survive() {
    let ws = SocketWorkspace::new().unwrap();
    let dir = ws.path();
    let a = AppPreference::Gpu(GpuLaunchMode::Igpu);
    let b = AppPreference::Gpu(GpuLaunchMode::Dgpu);
    let clear = AppPreference::Gpu(GpuLaunchMode::Auto);
    let cpu = AppPreference::Cpu(vec![2]);
    save_app_preference(dir, "a", None, &a).unwrap();
    save_app_preference(dir, "b", None, &b).unwrap();
    save_app_preference(dir, "a", None, &cpu).unwrap();
    assert_eq!(
        save_app_preference(dir, "a", Some(&clear), &b),
        Err(PreferenceError::Conflict)
    );
    let same = save_app_preference(dir, "a", Some(&a), &a).unwrap();
    assert!(!same.changed);
    assert_eq!(same.history, UndoStatus::Undo);
    assert_eq!(undo_app_preference(dir, "a", &a).unwrap().value, clear);
    assert_eq!(
        inspect_app_preference(dir, "b", PreferenceKind::Gpu)
            .unwrap()
            .value,
        b
    );
    assert_eq!(
        inspect_app_preference(dir, "a", PreferenceKind::Cpu)
            .unwrap()
            .value,
        cpu
    );
    assert_eq!(undo_app_preference(dir, "a", &clear).unwrap().value, a);
    let path = dir.join(PreferenceKind::Gpu.filename());
    let manual = fs::read_to_string(&path)
        .unwrap()
        .replace("\"igpu\"", "\"integrated\"");
    fs::write(&path, &manual).unwrap();
    assert_eq!(
        inspect_app_preference(dir, "a", PreferenceKind::Gpu)
            .unwrap()
            .history,
        UndoStatus::Conflict
    );
    assert_eq!(
        undo_app_preference(dir, "a", &a),
        Err(PreferenceError::Conflict)
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), manual);
    undo_app_preference(dir, "b", &b).unwrap();
    assert!(
        fs::read_to_string(&path)
            .unwrap()
            .contains("\"integrated\"")
    );
}

#[test]
fn reset_never_drops_extensions_or_damaged_siblings() {
    let ws = SocketWorkspace::new().unwrap();
    let dir = ws.path();
    let path = dir.join(PreferenceKind::Cpu.filename());
    let raw = r#"{"b":{"cpus":"oops"}, "a":{"cpus":[2,1], "extra" : [1.230, "},:"], "updated_at_ms":66}}"#;
    fs::write(&path, raw).unwrap();
    assert_eq!(
        crate::load_cpu_affinity_prefs(dir).get("a"),
        Some(&vec![1, 2])
    );
    assert_eq!(
        save_app_preference(dir, "b", None, &AppPreference::Cpu(vec![1])),
        Err(PreferenceError::Malformed)
    );
    let clear = AppPreference::Cpu(vec![]);
    save_app_preference(dir, "a", None, &clear).unwrap();
    let reset = fs::read_to_string(&path).unwrap();
    assert_eq!(
        reset,
        r#"{"b":{"cpus":"oops"}, "a":{"extra" : [1.230, "},:"]}}"#
    );
    assert!(crate::load_cpu_affinity_prefs(dir).is_empty());
    undo_app_preference(dir, "a", &clear).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), raw);
}

#[test]
fn custom_env_edits_preserve_unchanged_values_and_refuse_lossy_writes() {
    let ws = SocketWorkspace::new().unwrap();
    let dir = ws.path();
    let path = dir.join(PreferenceKind::Launch.filename());
    let raw = r#"{"a":{"force_wayland":false,"custom_env":{"F":"\u0078", "B" : "3"},"new":{"n":1e100}},"b":{"custom_env":{"PATH":"evil","OK":"yes"}},"c":2}"#;
    fs::write(&path, raw).unwrap();
    let profiles = crate::load_app_launch_profiles(dir);
    assert_eq!(profiles.len(), 2);
    assert_eq!(profiles["b"].custom_env.len(), 1);
    assert_eq!(profiles["a"].custom_env["F"], "x");
    assert!(crate::set_app_launch_profile(dir, "b", &profiles["b"]).is_err());
    let mut updated = profiles["a"].clone();
    updated.custom_env.insert("B".into(), "new".into());
    crate::set_app_launch_profile(dir, "a", &updated).unwrap();
    let written = fs::read_to_string(&path).unwrap();
    assert_eq!(written, raw.replace("\"3\"", "\"new\""));
    let expected = AppPreference::Launch(updated);
    let clear = AppPreference::Launch(AppLaunchProfile::default());
    save_app_preference(dir, "a", Some(&expected), &clear).unwrap();
    assert!(
        fs::read_to_string(&path)
            .unwrap()
            .contains(r#""a":{"new":{"n":1e100}}"#)
    );
    undo_app_preference(dir, "a", &clear).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), written);
}

#[test]
fn malformed_oversized_and_duplicate_documents_remain_intact() {
    let ws = SocketWorkspace::new().unwrap();
    let dir = ws.path();
    let path = dir.join(PreferenceKind::Gpu.filename());
    let value = AppPreference::Gpu(GpuLaunchMode::Igpu);
    for raw in [
        r#"{"a":"auto","a":"igpu"}"#.to_owned(),
        r#"{"a":{"mode":"unsupported"}}"#.to_owned(),
        r#"{"a":{"mode":"auto","mode":"dgpu"}}"#.to_owned(),
        "{broken".to_owned(),
        format!("{{}}{}", " ".repeat(PreferenceKind::Gpu.limit())),
        format!("{{}}{}", " ".repeat(PreferenceKind::Gpu.limit() - 2)),
        format!(
            "{{{}}}",
            (0..2048)
                .map(|i| format!("\"k{i}\":{{}}"))
                .collect::<Vec<_>>()
                .join(",")
        ),
    ] {
        fs::write(&path, &raw).unwrap();
        assert!(save_app_preference(dir, "a", None, &value).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), raw);
        assert!(
            !dir.join(".app-undo/gpu")
                .join(history::filename("a"))
                .exists()
        );
    }
}

#[test]
fn private_history_lock_links_and_corrupt_restore_cannot_affect_neighbors() {
    let ws = SocketWorkspace::new().unwrap();
    let dir = ws.path();
    let value = AppPreference::Gpu(GpuLaunchMode::Dgpu);
    let clear = AppPreference::Gpu(GpuLaunchMode::Auto);
    let history_dir = dir.join(".app-undo/gpu");
    let backup = history_dir.join(history::filename("a"));
    let path = dir.join(PreferenceKind::Gpu.filename());
    let other = dir.join("other");
    fs::create_dir(&other).unwrap();
    symlink(&other, dir.join(".app-undo")).unwrap();
    assert!(save_app_preference(dir, "a", None, &value).is_err());
    assert!(!path.exists());
    assert_eq!(fs::read_dir(&other).unwrap().count(), 0);
    fs::remove_file(dir.join(".app-undo")).unwrap();
    fs::write(&path, r#"{"a":"dgpu","b":"igpu"}"#).unwrap();
    save_app_preference(dir, "a", None, &clear).unwrap();
    for (p, mode) in [(&history_dir, 0o700), (&backup, 0o600), (&path, 0o600)] {
        assert_eq!(fs::metadata(p).unwrap().mode() & 0o777, mode);
    }
    let raw = fs::read_to_string(&path).unwrap();
    let lock = DirectoryLock::acquire(open_dir(&history_dir).unwrap()).unwrap();
    assert_eq!(
        save_app_preference(dir, "b", None, &value),
        Err(PreferenceError::Busy)
    );
    save_app_preference(dir, "b", None, &AppPreference::Cpu(vec![2])).unwrap();
    drop(lock);
    let original: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&backup).unwrap()).unwrap();
    for (key, bad) in [
        ("id", "b"),
        ("before", "null"),
        ("version", "wrong"),
        ("kind", "cpu"),
    ] {
        let mut tampered = original.clone();
        tampered[key] = bad.into();
        fs::write(&backup, tampered.to_string()).unwrap();
        assert!(undo_app_preference(dir, "a", &clear).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), raw);
    }
    let mut tampered = original;
    tampered["layout"]["suffix"] = r#","evil":"dgpu","#.into();
    fs::write(&backup, tampered.to_string()).unwrap();
    assert!(undo_app_preference(dir, "a", &clear).is_err());
    fs::remove_file(&backup).unwrap();
    symlink(&path, &backup).unwrap();
    assert!(save_app_preference(dir, "a", None, &value).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), raw);
}

#[test]
fn invalid_entries_do_not_disable_other_apps_or_setting_families() {
    let ws = SocketWorkspace::new().unwrap();
    let dir = ws.path();
    let kind = PreferenceKind::Launch;
    let path = dir.join(kind.filename());
    let broken = r#"{"custom_env":{"SYSTEMD_BUS_ADDRESS":"ignored"}}"#;
    let source = format!(r#"{{"bad.desktop":{broken},"ok.desktop":{{"gamemode":true}}}}"#);
    fs::write(&path, &source).unwrap();
    assert_eq!(
        launch_value(dir, "bad.desktop", kind),
        Err(PreferenceError::Malformed)
    );
    assert!(
        matches!(launch_value(dir,"ok.desktop",kind),Ok(AppPreference::Launch(p)) if p.gamemode)
    );
    assert_eq!(
        launch_value(dir, "bad.desktop", PreferenceKind::Gpu),
        Ok(AppPreference::Gpu(GpuLaunchMode::Auto))
    );
    let other = AppPreference::Launch(crate::AppLaunchProfile::default());
    save_app_preference(dir, "ok.desktop", None, &other).unwrap();
    assert!(fs::read_to_string(&path).unwrap().contains(broken));
    undo_app_preference(dir, "ok.desktop", &other).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), source);
    for (data, reason) in [
        (vec![0xff], PreferenceError::Malformed),
        (vec![b' '; kind.limit() + 1], PreferenceError::TooLarge),
    ] {
        fs::write(&path, &data).unwrap();
        assert_eq!(launch_value(dir, "ok.desktop", kind), Err(reason));
        assert_eq!(fs::read(&path).unwrap(), data);
    }
}

#[test]
fn application_id_limit_counts_bytes_independently_of_label_width() {
    let valid = format!("{}{}.desktop", "长".repeat(80), "X".repeat(8));
    assert_eq!(valid.len(), 256);
    assert!(super::codec::validate_id(&valid).is_ok());
    assert_eq!(
        super::codec::validate_id(&format!("a{valid}")),
        Err(PreferenceError::Invalid)
    );
}
