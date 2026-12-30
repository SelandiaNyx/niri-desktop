//! Validate stop receipts against exact user-owned outputs without starting
//! the desktop or any media helper. A reported path alone is never proof.
use super::*;
use niridesk_fs::transaction::{PendingStream, PrivateStage};
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::{FileExt, symlink};

fn publish(path: &Path) -> Value {
    let file = PendingStream::create(path).unwrap();
    file.file().write_all_at(b"video", 0).unwrap();
    let published = file.publish(5).unwrap();
    json!({
        "output_path": path,
        "frames_written": 5,
        "duration_ms": 190,
        "file_size_bytes": published.length,
        "file_device": published.stamp.dev,
        "file_inode": published.stamp.ino,
        "file_modified": published.stamp.mtime,
        "file_changed": published.stamp.ctime
    })
}

#[test]
fn missing_or_contradictory_reports_cannot_confirm_a_save() {
    let root = PrivateStage::in_runtime("record").unwrap();
    let out = root.path().join("clip.mp4");
    let report = publish(&out);
    let parse = |receipt: &Value| {
        verify(
            &serde_json::to_vec(receipt).unwrap(),
            root.directory(),
            &out,
        )
    };
    let ok = parse(&report).unwrap();
    assert_eq!(ok.duration_ms, 190);
    assert_eq!(ok.file_size_bytes, 5);
    assert_eq!(ok.output_path, out);
    for (key, value) in [
        ("frames_written", json!(0)),
        ("file_size_bytes", json!(6)),
        ("file_inode", json!(0)),
        ("file_device", json!(u64::MAX)),
        ("file_modified", json!([0, 0])),
        ("file_changed", json!([0, 0])),
        ("output_path", json!(root.path().join("other.mp4"))),
    ] {
        let mut mismatch = report.clone();
        mismatch[key] = value;
        assert!(parse(&mismatch).is_err());
    }
    assert!(parse(&json!({})).is_err());
    assert!(verify(&[], root.directory(), &out).is_err());
    assert!(
        verify(
            &vec![b' '; REPORT_LIMIT as usize + 1],
            root.directory(),
            &out
        )
        .is_err()
    );
}

#[test]
fn byte_identical_replacements_and_links_are_not_the_reported_file() {
    let root = PrivateStage::in_runtime("record").unwrap();
    let out = root.path().join("clip.mp4");
    let first = serde_json::to_vec(&publish(&out)).unwrap();
    let moved = out.with_extension("saved");
    fs::rename(&out, &moved).unwrap();
    symlink(&moved, &out).unwrap();
    assert!(verify(&first, root.directory(), &out).is_err());
    fs::remove_file(&out).unwrap();
    let second = serde_json::to_vec(&publish(&out)).unwrap();
    assert!(verify(&first, root.directory(), &out).is_err());
    assert!(verify(&second, root.directory(), &out).is_ok());
    fs::hard_link(&out, root.path().join("extra")).unwrap();
    assert!(verify(&second, root.directory(), &out).is_err());
    assert_eq!(fs::read(&out).unwrap(), b"video");
    assert_eq!(fs::read(&moved).unwrap(), b"video");
}
