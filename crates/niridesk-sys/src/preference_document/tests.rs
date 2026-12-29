//! Synthetic state roots only. No session, hardware, manager or theme reload.
//! Exercise ordinary and conflicting writes, read-only failures, private
//! permissions, exact historical undo and isolation from neighbouring files.

use super::*;
use crate::fs_safe::sockets::SocketWorkspace;
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
};

fn history(root: &Path, file: File) -> PathBuf {
    root.join("preference-history")
        .join(file.name())
        .join("latest.json")
}

fn assert_stale<T>(result: io::Result<T>) {
    assert_eq!(
        result.err().map(|e| e.kind()),
        Some(ErrorKind::AlreadyExists)
    );
}

#[test]
fn first_read_is_passive_first_edit_is_private_and_reversible() {
    let dir = SocketWorkspace::new().unwrap();
    let root = dir.join("state/niridesk");
    let kind = File::Performance;
    let opened = Document::open_in(&root, kind).unwrap();
    assert_eq!(opened.raw(), EMPTY);
    assert!(opened.undo_preview().is_none());
    opened.patch(&[]).unwrap();
    assert!(!root.exists());
    let patch = [
        ("mode", r#""balanced""#.to_owned()),
        ("work_mode", r#""balanced""#.to_owned()),
        ("auto_dynamic", "false".into()),
    ];
    let saved = opened.patch(&patch).unwrap();
    let target = root.join(kind.name());
    for path in [&target, &history(&root, kind)] {
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    assert!(!saved.same_revision(&opened));
    assert_stale(opened.check_current());
    let receipt = fs::read(history(&root, kind)).unwrap();
    let unchanged = saved.patch(&patch).unwrap();
    assert!(unchanged.same_revision(&saved));
    assert_eq!(unchanged.undo_preview(), Some(EMPTY));
    assert_eq!(fs::read(history(&root, kind)).unwrap(), receipt);
    let restored = Document::open_in(&root, kind).unwrap().undo().unwrap();
    assert!(!target.exists());
    assert!(restored.undo().is_err());
    assert!(saved.undo().is_err());
}

#[test]
fn edits_and_undo_preserve_opaque_objects_escaped_keys_and_number_spelling() {
    let dir = SocketWorkspace::new().unwrap();
    let kind = File::Appearance;
    let path = dir.join(kind.name());
    let raw = "{\r\n \"opaque\": [1234567890123456789012345,{\"a\":\"中\"}],\r\n \"pre\\u0073et\" : \"A\", \"font_size\":12.000\r\n}\r\n";
    fs::write(&path, raw).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
    let source = Document::open_in(&dir, kind).unwrap();
    let saved = source
        .patch(&[
            ("rail_show_telemetry", "false".into()),
            ("preset", r#""B""#.into()),
            ("font_size", "12.0".into()),
            ("dynamic_seeds", r##"["#123456"]"##.into()),
        ])
        .unwrap();
    let expected = raw.replace("\"A\"", "\"B\"").replace(
        "12.000",
        r##"12.000,"rail_show_telemetry":false,"dynamic_seeds":["#123456"]"##,
    );
    assert_eq!(saved.raw(), expected);
    assert_eq!(fs::read_to_string(&path).unwrap(), expected);
    assert_eq!(saved.undo_preview(), Some(raw));
    assert_eq!(saved.undo().unwrap().raw(), raw);
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o640
    );
}

#[test]
fn external_edits_and_byte_identical_replacements_are_never_overwritten() {
    let dir = SocketWorkspace::new().unwrap();
    let kind = File::NightLight;
    let path = dir.join(kind.name());
    let save = |doc: &Document| doc.patch(&[("enabled", "true".into())]);
    let initial = Document::open_in(&dir, kind).unwrap();
    let current = save(&initial).unwrap();
    assert_stale(save(&initial));
    let copy = dir.join("manual");
    fs::write(&copy, current.raw()).unwrap();
    fs::rename(&copy, &path).unwrap();
    assert_stale(current.check_current());
    assert_stale(save(&current));
    assert_stale(current.undo());
    let reloaded = Document::open_in(&dir, kind).unwrap();
    assert!(!reloaded.same_revision(&current));
    assert!(reloaded.undo_preview().is_none());
    let manual = r#"{"enabled":false,"custom":"keep"}"#;
    fs::write(&path, manual).unwrap();
    assert_stale(save(&reloaded));
    assert_eq!(fs::read_to_string(&path).unwrap(), manual);
}

#[test]
fn bad_input_and_ambiguous_fields_never_authorize_default_replacement() {
    let dir = SocketWorkspace::new().unwrap();
    let file = File::NightLight;
    let path = dir.join(file.name());
    for input in [
        "null",
        "[]",
        "{",
        r#"{"enabled":0}"#,
        r#"{"enabled":false,"\u0065nabled":true}"#,
        r#"{"x":[{"a":1,"\u0061":2}]}"#,
        r#"{"kelvin":2000}"#,
        r#"{"start_hour":24}"#,
    ] {
        fs::write(&path, input).unwrap();
        assert!(Document::open_in(&dir, file).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), input);
    }
    for input in [vec![0xff], vec![b' '; LIMIT + 1]] {
        fs::write(&path, input).unwrap();
        assert!(Document::open_in(&dir, file).is_err());
    }
    fs::remove_file(&path).unwrap();
    let source = Document::open_in(&dir, file).unwrap();
    for (name, value) in [
        ("enabled", "null"),
        ("enable", "true"),
        ("mode", r#""gaming""#),
        ("schedule", ""),
        ("enabled", " true"),
        ("end_hour", "25"),
        ("kelvin", "6501"),
    ] {
        assert!(source.patch(&[(name, value.to_owned())]).is_err());
    }
    assert!(
        source
            .patch(&[("enabled", "false".into()), ("enabled", "true".into())])
            .is_err()
    );
    assert!(!path.exists());
    assert!(!history(&dir, file).exists());
}

#[test]
fn fields_and_undo_are_per_document_including_corrupted_history() {
    let dir = SocketWorkspace::new().unwrap();
    let night = Document::open_in(&dir, File::NightLight).unwrap();
    let power = Document::open_in(&dir, File::Performance).unwrap();
    assert!(!power.same_revision(&night));
    for key in ["gaming_vrr", "gaming_auto_dnd", "enabled", "future"] {
        assert!(power.patch(&[(key, "true".into())]).is_err());
    }
    let on = night.patch(&[("enabled", "true".into())]).unwrap();
    let dynamic = power.patch(&[("auto_dynamic", "true".into())]).unwrap();
    let journal = history(&dir, File::NightLight);
    let mut body: serde_json::Value = serde_json::from_slice(&fs::read(&journal).unwrap()).unwrap();
    body["original"] = r#"{"extension":4}"#.into();
    fs::write(&journal, serde_json::to_vec(&body).unwrap()).unwrap();
    assert!(on.undo().is_err());
    let checked = Document::open_in(&dir, File::NightLight).unwrap();
    assert!(checked.undo_preview().is_none());
    fs::write(&journal, b"broken").unwrap();
    assert!(checked.patch(&[("enabled", "false".into())]).is_err());
    assert_eq!(
        fs::read_to_string(dir.join(File::NightLight.name())).unwrap(),
        on.raw()
    );
    assert!(dynamic.undo().is_ok());
}

#[test]
fn links_and_unsafe_modes_never_redirect_a_write() {
    let dir = SocketWorkspace::new().unwrap();
    let kind = File::Appearance;
    let path = dir.join(kind.name());
    let manual = dir.join("untouched");
    fs::write(&manual, "{}").unwrap();
    symlink(&manual, &path).unwrap();
    assert!(Document::open_in(&dir, kind).is_err());
    fs::remove_file(&path).unwrap();
    fs::hard_link(&manual, &path).unwrap();
    assert!(Document::open_in(&dir, kind).is_err());
    fs::remove_file(&path).unwrap();
    fs::write(&path, "{}").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o666)).unwrap();
    assert!(Document::open_in(&dir, kind).is_err());
    assert_eq!(fs::read_to_string(&manual).unwrap(), "{}");
}

#[test]
fn a_replaced_empty_state_root_has_a_different_identity() {
    let dir = SocketWorkspace::new().unwrap();
    let root = dir.join("niridesk");
    fs::create_dir(&root).unwrap();
    let source = Document::open_in(&root, File::Performance).unwrap();
    fs::rename(&root, dir.join("old")).unwrap();
    fs::create_dir(&root).unwrap();
    assert_stale(source.check_current());
    assert_stale(source.patch(&[("auto_dynamic", "false".into())]));
    assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
}

#[test]
fn simultaneous_writers_have_one_winner_and_one_usable_receipt() {
    use std::{sync::Barrier, thread};
    let dir = SocketWorkspace::new().unwrap();
    let kind = File::NightLight;
    let path = dir.join(kind.name());
    let original = r#"{"enabled":false,"custom":{"vrr":true}}"#;
    fs::write(&path, original).unwrap();
    let source = Document::open_in(&dir, kind).unwrap();
    let start = Barrier::new(2);
    let race = |key| {
        start.wait();
        source.patch(&[(key, "true".to_owned())])
    };
    let outcomes = thread::scope(|scope| {
        let first = scope.spawn(|| race("enabled"));
        let second = scope.spawn(|| race("schedule"));
        [first.join().unwrap(), second.join().unwrap()]
    });
    assert_eq!(outcomes.iter().filter(|v| v.is_ok()).count(), 1);
    let chosen = outcomes.into_iter().find_map(Result::ok).unwrap();
    let latest = Document::open_in(&dir, kind).unwrap();
    assert!(chosen.same_revision(&latest));
    assert_eq!(latest.undo_preview(), Some(original));
    assert_eq!(latest.undo().unwrap().raw(), original);
}

#[test]
fn wallpaper_and_profile_have_distinct_changes_and_stale_undo_cannot_clobber_either() {
    let root = SocketWorkspace::new().unwrap();
    let name = "gaming_pause_wallpaper";
    let keys = [name, "gaming_mute_wallpaper"];
    let modes = ["mode", "work_mode", "auto_dynamic"];
    let kind = File::Performance;
    let path = root.join(kind.name());
    let raw = r#"{"custom":39,"gaming_pause_wallpaper":true}"#;
    fs::write(&path, raw).unwrap();
    let base = Document::open_in(&root, kind).unwrap();
    assert!(!base.undo_changes_only(&modes));
    assert!(
        base.patch(&[(name, "false".into()), ("mode", r#""gaming""#.into())])
            .is_err()
    );
    assert!(base.patch(&[(name, "0".into())]).is_err());
    let wall = base
        .patch(&[(name, "false".into()), (keys[1], "true".into())])
        .unwrap();
    assert!(wall.undo_changes_only(&keys));
    assert!(!wall.undo_changes_only(&[name]));
    assert!(!wall.undo_changes_only(&modes));
    let mode = wall.patch(&[("auto_dynamic", "true".into())]).unwrap();
    assert!(mode.undo_changes_only(&modes));
    assert!(!mode.undo_changes_only(&keys));
    assert_stale(wall.undo());
    assert_eq!(fs::read_to_string(&path).unwrap(), mode.raw());
    let restored = mode.undo().unwrap();
    assert_eq!(restored.raw(), wall.raw());
    assert!(restored.undo_preview().is_none());
    assert!(wall.undo().is_err());
    fs::write(&path, r#"{"gaming_mute_wallpaper":"yes"}"#).unwrap();
    assert!(Document::open_in(&root, kind).is_err());
}
