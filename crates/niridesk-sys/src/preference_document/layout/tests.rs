//! Isolated preference fixtures only. No live probe is evaluated, even when
//! the source describes a unit, file or port. Verify exact bytes and detachment.

use super::*;
use crate::{RailPlacement, RailPlacementDocument, fs_safe::sockets::SocketWorkspace};
use std::fs;

const RECORD: &str = r#"{ "id" : "meter", "label":"M", "future":1e1000,
  "probe":{"kind":"local_tcp_port","port":83, "color":[7, 8,9]}}"#;
const OTHER: &str = r#"{"id":"disk","label":"D","probe":{"kind":"sysfs_thermal"}}"#;
fn sample() -> String {
    format!(
        "{{\n  \"future\" : 1234567890123456789901,\n  \"capsules\": [ {RECORD} , {OTHER} ]\n}}\n"
    )
}

#[test]
fn switches_and_order_leave_probes_opaque_and_can_undo_across_reopen() {
    let root = SocketWorkspace::new().unwrap();
    let path = root.join("rail-layout.json");
    fs::write(&path, sample()).unwrap();
    let doc = RailLayoutDocument::open_in(&root).unwrap();
    let mut edit = doc.value().clone();
    edit.end_controls_order.swap(3, 4);
    edit.show_activity_dots = false;
    let next = doc.set(&edit).unwrap();
    assert_eq!(next.value(), &edit);
    let saved = fs::read_to_string(&path).unwrap();
    assert!(saved.contains(&format!("[ {RECORD} , {OTHER} ]")));
    assert!(saved.contains("\"future\" : 1234567890123456789901"));
    assert!(!saved.contains("show_perf_button"));
    assert!(doc.set(doc.value()).is_err());
    let reloaded = RailLayoutDocument::open_in(&root).unwrap();
    assert_eq!(reloaded.set(&edit).unwrap().revision(), next.revision());
    assert_eq!(reloaded.undo_preview(), Some(doc.value()));
    reloaded.undo().unwrap();
    assert_eq!(fs::read_to_string(path).unwrap(), sample());
}

#[test]
fn toggle_delete_add_preserve_retained_record_and_nested_extensions() {
    let root = SocketWorkspace::new().unwrap();
    let path = root.join("rail-layout.json");
    fs::write(&path, sample()).unwrap();
    let doc = RailLayoutDocument::open_in(&root).unwrap();
    let mut edit = doc.value().clone();
    edit.capsules[0].enabled = false;
    edit.capsules[0].interval_secs = 132;
    edit.capsules[0].hide_when_inactive = true;
    let toggled = doc.set(&edit).unwrap();
    let raw = fs::read_to_string(&path).unwrap();
    assert_eq!(toggled.value(), &edit);
    assert!(raw.contains("1e1000"));
    assert!(raw.contains("\"color\":[7, 8,9]"));
    assert!(raw.contains(OTHER));
    assert_eq!(toggled.undo_preview(), Some(doc.value()));
    let mut new = edit.capsules.pop().unwrap();
    new.id = "fresh".to_owned();
    edit.capsules.push(new);
    let updated = toggled.set(&edit).unwrap();
    assert_eq!(updated.value(), &edit);
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains("1e1000"));
    assert!(!text.contains(OTHER));
    assert!(text.contains("fresh"));
    updated.undo().unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), raw);
}

#[test]
fn unsafe_rewrites_are_rejected_and_external_edits_end_undo() {
    let root = SocketWorkspace::new().unwrap();
    let path = root.join("rail-layout.json");
    fs::write(&path, sample()).unwrap();
    let doc = RailLayoutDocument::open_in(&root).unwrap();
    let mut bad = doc.value().clone();
    bad.capsules.swap(0, 1);
    assert!(doc.set(&bad).is_err());
    bad.capsules.swap(0, 1);
    bad.capsules[1].label = "changed".into();
    assert!(doc.set(&bad).is_err());
    bad.capsules[1].label = "D".into();
    bad.capsules[1].probe = DeclarativeProbeKind::LocalTcpPort { port: 0 };
    assert!(doc.set(&bad).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), sample());
    let mut next = doc.value().clone();
    next.show_tray = false;
    let saved = doc.set(&next).unwrap();
    fs::write(&path, "{\"manual\":1}").unwrap();
    assert!(saved.set(doc.value()).is_err());
    assert!(saved.undo().is_err());
    assert!(
        RailLayoutDocument::open_in(&root)
            .unwrap()
            .undo_preview()
            .is_none()
    );
    assert_eq!(fs::read_to_string(path).unwrap(), "{\"manual\":1}");
}

#[test]
fn corrupt_or_ambiguous_file_never_enters_the_editor() {
    let root = SocketWorkspace::new().unwrap();
    let path = root.join("rail-layout.json");
    for bad in [
        "{".to_owned(),
        r#"{"show_tray":4}"#.into(),
        r#"{"end_controls_order":["network","network"]}"#.into(),
        sample().replace("83,", r#"83,"p\u006frt":99,"#),
        sample().replace("83,", "0,"),
        sample().replace("disk", "meter"),
        format!("{{\"future\":\"{}\"}}", "x".repeat(128 * 1024)),
    ] {
        fs::write(&path, &bad).unwrap();
        assert!(RailLayoutDocument::open_in(&root).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), bad);
    }
}

#[test]
fn creation_is_reversible_and_independent_of_placement() {
    let root = SocketWorkspace::new().unwrap();
    let path = root.join("rail-layout.json");
    let doc = RailLayoutDocument::open_in(&root).unwrap();
    doc.set(doc.value()).unwrap();
    assert!(!path.exists());
    let mut edit = doc.value().clone();
    edit.show_running_apps = false;
    let next = doc.set(&edit).unwrap();
    let placement = RailPlacementDocument::open_in(&root)
        .unwrap()
        .set(RailPlacement::All)
        .unwrap();
    next.check_current().unwrap();
    next.undo().unwrap();
    assert!(!path.exists());
    placement.check_current().unwrap();
    placement.undo().unwrap();
}
