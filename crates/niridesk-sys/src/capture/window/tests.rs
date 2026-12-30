//! Receipt and helper-compatibility tests. Only private staged files,
//! no display, real clipboard, external helper or user screenshots.

use super::*;
use niridesk_fs::transaction::{PendingStream, PrivateStage};
use serde_json::json;
use std::os::unix::fs::{FileExt, symlink};

#[test]
fn older_ambiguous_or_oversized_help_never_runs_an_interactive_request() {
    assert!(advertises_picker(b"window [--pick] [--save]"));
    assert!(advertises_picker(b"  --pick  choose a window"));
    assert!(!advertises_picker(b"window [--copy] [--save]"));
    assert!(!advertises_picker(b"--picker --pick-color"));
    assert!(!advertises_picker(
        &[b"--pick ".as_slice(), &vec![b' '; LIMIT]].concat()
    ));
}

#[test]
fn cancellation_is_a_distinct_non_success_receipt() {
    let private = PrivateStage::in_runtime("window").unwrap();
    let path = private.path().join("never.png");
    let mut report = json!({"mode":"picked-window","cancelled":true,"copied_image":false});
    let parse = |data: &serde_json::Value, success| {
        verify(&serde_json::to_vec(data).unwrap(), success, &path).unwrap_err()
    };
    assert_eq!(parse(&report, false), PickWindowError::Cancelled);
    assert_eq!(parse(&report, true), PickWindowError::Failed);
    report["copied_image"] = json!(true);
    assert_eq!(parse(&report, false), PickWindowError::Failed);
    assert!(!path.exists());
}

#[test]
fn result_requires_the_exact_image_mode_path_and_fresh_publication() {
    let private = PrivateStage::in_runtime("window").unwrap();
    let path = private.path().join("one.png");
    let write = || {
        let stage = PendingStream::create(&path).unwrap();
        stage.file().write_all_at(b"fixture", 0).unwrap();
        stage.publish(7).unwrap()
    };
    let file = write();
    let mut report = json!({
        "mode":"picked-window","cancelled":false,"copied_image":true,
        "physical_size":{"width":120,"height":96},"saved_path":path,
        "published":{"length":file.length,"device":file.stamp.dev,"inode":file.stamp.ino,
            "modified":file.stamp.mtime,"changed":file.stamp.ctime}
    });
    let parse = |data: &serde_json::Value| verify(&serde_json::to_vec(data).unwrap(), true, &path);
    assert!(parse(&report).unwrap().copied_image);
    report["copied_image"] = json!(false);
    let saved = parse(&report).unwrap();
    assert!(!saved.copied_image);
    assert_eq!(saved.saved_path, path);
    for (key, value) in [
        ("mode", json!("window")),
        ("mode", json!("screen")),
        ("physical_size", json!({"width":0,"height":96})),
        ("saved_path", json!(private.path().join("other.png"))),
        ("published", json!(null)),
    ] {
        let mut bad = report.clone();
        bad[key] = value;
        assert!(parse(&bad).is_err());
    }
    let payload = serde_json::to_vec(&report).unwrap();
    assert!(verify(&payload, false, &path).is_err());
    assert!(
        verify(
            &[payload.as_slice(), &vec![b' '; LIMIT]].concat(),
            true,
            &path
        )
        .is_err()
    );
    let moved = private.path().join("old.png");
    std::fs::rename(&path, &moved).unwrap();
    symlink(&moved, &path).unwrap();
    assert!(parse(&report).is_err());
    std::fs::remove_file(&path).unwrap();
    write();
    assert!(parse(&report).is_err());
}
