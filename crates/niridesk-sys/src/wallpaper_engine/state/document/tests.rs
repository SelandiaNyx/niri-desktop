//! Only disposable user-owned JSON and journal fixtures. Never open a
//! desktop path or start a renderer, a player or a user command.
use super::*;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};

struct Fixture(crate::system_ops::TempStageDir);

impl Fixture {
    fn new() -> Self {
        Self(crate::system_ops::create_unique_stage_dir("wp-review").unwrap())
    }
    fn path(&self) -> PathBuf {
        self.0.0.join("wallpaper.json")
    }
    fn write(&self, content: &str) {
        fs::write(self.path(), content).unwrap()
    }
    fn raw(&self) -> String {
        fs::read_to_string(self.path()).unwrap()
    }
    fn open(&self) -> WallpaperDocument {
        WallpaperDocument::open(&self.path()).unwrap()
    }
}

#[test]
fn first_save_is_private_and_undo_restores_absence_without_redo() {
    let fixture = Fixture::new();
    let view = fixture.open();
    assert!(!fixture.path().exists());
    assert_eq!(fs::read_dir(&fixture.0.0).unwrap().count(), 0);
    let mut values = view.values().clone();
    values.audio.volume = 17;
    let saved = view.commit(&values).unwrap();
    assert!(saved.can_undo());
    assert!(saved.is_current().unwrap());
    assert!(!view.is_current().unwrap());
    assert_eq!(
        fs::metadata(fixture.path()).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let fresh = fixture.open().undo().unwrap();
    assert!(!fixture.path().exists());
    assert!(!fresh.can_undo());
    assert!(saved.undo().is_err());
}

#[test]
fn unknown_keys_and_same_time_edits_survive_stale_volume_state() {
    let f = Fixture::new();
    f.write(r#"{"selection":{"path":"first"},"audio":{"volume":32}}"#);
    let volume = f.open();
    let mut draft = volume.values().clone();
    draft.audio.volume = 76;
    let previous = f.path().metadata().unwrap().modified().unwrap();
    let other = f.0.0.join("other");
    let raw = concat!(
        "\u{feff}",
        r#"{ "selection":{"path":"second","unknown":6.23000},"audio":{"volume":32,"third":[1]},"extra":4.900 }"#,
        "\r\n"
    );
    fs::write(&other, raw).unwrap();
    fs::File::open(&other)
        .unwrap()
        .set_modified(previous)
        .unwrap();
    fs::rename(&other, f.path()).unwrap();
    let applied = volume.commit(&draft).unwrap();
    assert_eq!(f.raw(), raw.replace("32", "76"));
    assert_eq!(applied.values().selection.as_ref().unwrap().path, "second");
    assert!(!format!("{applied:?}").contains("second"));
    let fresh = f.open();
    fresh.undo().unwrap();
    assert_eq!(f.raw(), raw);
}

#[test]
fn unreadable_or_ambiguous_state_never_becomes_a_detached_write_target() {
    let f = Fixture::new();
    for raw in [
        "{",
        r#"{"dup":1,"d\u0075p":2}"#,
        r#"{"audio":{"volume":1,"volume":9}}"#,
    ] {
        f.write(raw);
        assert!(WallpaperDocument::open(&f.path()).is_err());
        assert!(WallpaperStateFile::default().save_to(&f.path()).is_err());
        assert_eq!(f.raw(), raw);
    }
    let link = f.0.0.join("link");
    symlink(f.path(), &link).unwrap();
    assert!(WallpaperDocument::open(&link).is_err());
}

fn changed(
    doc: &WallpaperDocument,
    edit: impl FnOnce(&mut WallpaperStateFile),
) -> WallpaperDocument {
    let mut proposed = doc.values().clone();
    edit(&mut proposed);
    doc.commit(&proposed).unwrap()
}

fn select(state: &mut WallpaperStateFile, path: &str) {
    state.selection = Some(super::super::WallpaperSelectionEntry {
        path: path.into(),
        mode: "image".into(),
        fallback: None,
    });
}

#[test]
fn volume_undo_survives_selection_mute_and_rotation_of_both_snapshot_slots() {
    let f = Fixture::new();
    let raw = r#"{ "audio" : { "volume" : 8, "plugin": [ 3.400 ] }, "selection":{"path":"a","mode":"image","x":64.00} }"#;
    f.write(raw);
    let first = f.open();
    let volume = changed(&first, |s| s.audio.volume = 14);
    let image = changed(&first, |s| select(s, "b"));
    let mute = changed(&image, |s| s.audio.muted = true);
    changed(&mute, |s| s.playlist.minutes = 10);
    assert!(!volume.is_current().unwrap());
    let revoked = volume.undo().unwrap();
    assert!(!revoked.can_undo());
    assert_eq!(revoked.values().audio.volume, 8);
    assert!(revoked.values().audio.muted);
    assert_eq!(revoked.values().playlist.minutes, 10);
    assert!(f.raw().contains(r#""path":"b","mode":"image","x":64.00"#));
    assert!(f.raw().contains(r#""plugin": [ 3.400 ]"#));
    assert!(volume.undo().is_err());
    assert!(!f.open().can_undo());
    let prior = image.undo().unwrap();
    assert_eq!(prior.values().selection.as_ref().unwrap().path, "a");
    assert!(prior.values().audio.muted);
    assert!(!mute.undo().unwrap().values().audio.muted);
}

#[test]
fn same_field_changed_back_and_outside_replacements_invalidate_undo() {
    let f = Fixture::new();
    f.write(r#"{"audio":{"volume":6}}"#);
    let first = f.open();
    let volume = changed(&first, |s| s.audio.volume = 42);
    let second = changed(&volume, |s| s.audio.volume = 5);
    let restored = changed(&second, |s| s.audio.volume = 42);
    assert!(volume.undo().is_err());
    let mut stale = volume.values().clone();
    stale.audio.volume = 28;
    assert!(volume.commit(&stale).is_err());
    let raw = f.raw();
    let other = f.0.0.join("other");
    fs::write(&other, &raw).unwrap();
    let mtime = f.path().metadata().unwrap().modified().unwrap();
    fs::File::open(&other).unwrap().set_modified(mtime).unwrap();
    fs::rename(other, f.path()).unwrap();
    assert!(!restored.is_current().unwrap());
    assert!(restored.undo().is_err());
    assert!(restored.commit(&stale).is_err());
    assert!(!f.open().can_undo());
    assert_eq!(f.raw(), raw);
}

#[test]
fn updated_target_is_rejected_and_disjoint_schedule_edit_preserves_live_history() {
    let f = Fixture::new();
    f.write(r#"{"playlist":{"enabled":false,"minutes":7,"extra":2.000}}"#);
    let old = f.open();
    let first = changed(&old, |s| s.playlist.minutes = 11);
    let mut stale = old.values().clone();
    stale.playlist.minutes = 29;
    assert!(old.commit(&stale).is_err());
    let history = changed(&old, |s| s.playlist.push_recent_history("keep", 32));
    assert_eq!(history.values().playlist.minutes, 11);
    let latest = first.undo().unwrap();
    assert_eq!(latest.values().playlist.minutes, 7);
    assert_eq!(latest.values().playlist.recent_history, ["keep"]);
    assert!(f.raw().contains(r#""extra":2.000"#));
}

#[test]
fn playlist_reordering_and_mode_changes_keep_raw_extensions_attached_to_their_path() {
    let f = Fixture::new();
    let original = concat!(
        "\u{feff}",
        r#"{"playlist":{"order":"manual","items":[{"path":"a","mode":"preview","ext":9.800 },{ "path":"b", "custom":{"id":1234567890123456789012} }],"later":2.7010}}"#
    );
    f.write(original);
    let doc = f.open();
    let favorite = changed(&doc, |s| {
        s.toggle_favorite("a");
    });
    assert!(f.raw().contains(r#""items":[{"path":"a","mode":"preview","ext":9.800 },{ "path":"b", "custom":{"id":1234567890123456789012} }]"#));
    let queue = changed(&doc, |s| {
        s.move_playlist_item(0, 1);
        s.playlist.items[0].mode = "live".into();
    });
    assert!(f.raw().contains(r#"{ "path":"b", "custom":{"id":1234567890123456789012},"mode":"live" },{"path":"a","mode":"preview","ext":9.800 }"#));
    assert!(queue.values().is_favorite("a"));
    let mut remove = queue.values().clone();
    remove.playlist.items.clear();
    assert!(queue.commit(&remove).is_err());
    let after = favorite.undo().unwrap();
    assert_eq!(after.values().playlist.items[0].path, "b");
    queue.undo().unwrap();
    assert_eq!(f.raw(), original);
}

#[test]
fn monitor_and_workshop_keys_are_indivisible_even_when_they_contain_slashes() {
    use super::super::WallpaperFitMode;
    let f = Fixture::new();
    let raw = r#"{"outputs":{"left/x":{"zoom":1.000,"other":123.400},"right":{"plugin":true}},"wallpaper_properties":{"/wall/a":{"alignment":"fill","tag":3.000},"/wall/b":{"tag":6}},"scene_properties":{"/scene":{"custom":42.0,"unknown":{"sub":1.0}}}}"#;
    f.write(raw);
    let old = f.open();
    let left = changed(&old, |s| {
        s.set_output_fit_mode("left/x", Some(WallpaperFitMode::Center));
        s.set_per_wallpaper_alignment("/wall/a", Some(WallpaperFitMode::Center));
    });
    let right = changed(&old, |s| {
        s.set_output_fit_mode("right", Some(WallpaperFitMode::Center));
        s.set_per_wallpaper_alignment("/wall/b", Some(WallpaperFitMode::Center));
        s.set_scene_property("/scene", "slider/7", "21");
    });
    assert!(f.raw().contains(r#""zoom":1.000,"other":123.400"#));
    assert!(f.raw().contains(r#""custom":42.0,"unknown":{"sub":1.0}"#));
    assert!(
        right
            .values()
            .output_override("left/x")
            .unwrap()
            .fit_mode
            .is_some()
    );
    let undone = left.undo().unwrap();
    assert!(
        undone
            .values()
            .output_override("left/x")
            .unwrap()
            .fit_mode
            .is_none()
    );
    assert!(
        undone
            .values()
            .output_override("right")
            .unwrap()
            .fit_mode
            .is_some()
    );
    assert_eq!(
        undone
            .values()
            .scene_property_value("/scene", "slider/7")
            .as_deref(),
        Some("21")
    );
    assert!(f.raw().contains(r#""alignment":"fill","tag":3.000"#));
    let mut reset = undone.values().clone();
    reset.reset_scene_properties("/scene");
    assert!(undone.commit(&reset).is_err());
}

#[test]
fn opaque_values_duplicate_list_keys_and_unsupported_numbers_are_protected() {
    let f = Fixture::new();
    let raw = r#"{"opaque":23.70,"playlist":{"items":[{"path":"dup"},{"path":"dup"}]}}"#;
    f.write(raw);
    let old = f.open();
    let mut changed = old.values().clone();
    changed.extra.clear();
    assert!(old.commit(&changed).is_err());
    let mut changed = old.values().clone();
    changed.playlist.items.pop();
    assert!(old.commit(&changed).is_err());
    let mut changed = old.values().clone();
    changed.display.zoom = f64::INFINITY;
    assert!(old.commit(&changed).is_err());
    assert_eq!(f.raw(), raw);
}

#[test]
fn detached_export_is_first_create_only_and_noop_has_no_new_receipt() {
    let f = Fixture::new();
    let mut state = WallpaperStateFile::default();
    state
        .extra
        .insert("external".into(), serde_json::json!(["manual"]));
    state.save_to(&f.path()).unwrap();
    let doc = f.open();
    assert!(doc.can_undo());
    state.save_to(&f.path()).unwrap();
    assert!(doc.is_current().unwrap());
    let unchanged = doc.commit(&state).unwrap();
    assert!(unchanged.is_current().unwrap());
    state.audio.muted = true;
    assert!(state.save_to(&f.path()).is_err());
    assert!(!unchanged.can_undo());
    assert!(unchanged.undo().is_err());
    doc.undo().unwrap();
    assert!(!f.path().exists());
}

fn records(f: &Fixture) -> PathBuf {
    fs::read_dir(f.0.0.join(storage::JOURNAL))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path()
}

#[test]
fn rejected_lock_corrupt_pending_and_foreign_storage_never_publish() {
    use crate::fs_safe::{effective_uid, transaction::Directory};
    let f = Fixture::new();
    f.write("{}");
    let doc = f.open();
    let mut next = doc.values().clone();
    next.audio.volume = 64;
    let root = Directory::open(&f.0.0, effective_uid()).unwrap();
    let lock = root.lock().unwrap();
    assert!(doc.commit(&next).is_err());
    assert_eq!(f.raw(), "{}");
    drop(lock);
    let pending = records(&f).join("prepared.json");
    let manual = f.0.0.join("manual");
    fs::write(&manual, "owned").unwrap();
    symlink(&manual, &pending).unwrap();
    assert!(doc.commit(&next).is_err());
    assert_eq!(f.raw(), "{}");
    assert_eq!(fs::read_to_string(&manual).unwrap(), "owned");
    assert!(!f.open().can_undo());
    fs::remove_file(pending).unwrap();
    let saved = doc.commit(&next).unwrap();
    fs::write(records(&f).join("images/second"), "owner").unwrap();
    next.audio.volume = 65;
    assert!(saved.commit(&next).is_err());
    assert_eq!(f.open().values().audio.volume, 64);
    assert_eq!(
        fs::read_to_string(records(&f).join("images/second")).unwrap(),
        "owner"
    );
}

#[test]
fn corrupt_active_image_disables_replay_and_crossed_receipts_do_not_authorize() {
    for swap in [false, true] {
        let f = Fixture::new();
        f.write(r#"{"audio":{"volume":6}}"#);
        let original = f.open();
        let saved = changed(&original, |s| s.audio.volume = 12);
        let image = records(&f).join("images/first");
        if swap {
            let second = Fixture::new();
            second.write("{}");
            changed(&second.open(), |s| s.audio.volume = 12);
            fs::copy(
                records(&second).join("latest.json"),
                records(&f).join("latest.json"),
            )
            .unwrap();
        } else {
            let other = f.0.0.join("other");
            fs::copy(&image, &other).unwrap();
            fs::rename(other, image).unwrap();
        }
        let now = f.open();
        assert!(!now.can_undo());
        assert!(saved.undo().is_err());
        assert_eq!(now.values().audio.volume, 12);
    }
}

#[test]
fn large_unknown_values_use_only_two_bounded_slots_no_inline_paths_and_restore_exactly() {
    let f = Fixture::new();
    let raw = format!(
        r#"{{"third":"{}","audio":{{"muted":false}}}}"#,
        "x".repeat(546_000)
    );
    f.write(&raw);
    let doc = f.open();
    let mut latest = changed(&doc, |s| select(s, "user-private-path"));
    let first_bytes = f.raw();
    for n in 0..3 {
        latest = changed(&latest, |s| s.audio.volume = 5 + n);
    }
    let ledger = records(&f);
    assert_eq!(fs::read_dir(ledger.join("images")).unwrap().count(), 2);
    for item in fs::read_dir(ledger.join("images")).unwrap() {
        let entry = item.unwrap();
        let meta = entry.metadata().unwrap();
        assert!(meta.len() as usize <= LIMIT + 80);
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    }
    for index in ["prepared.json", "latest.json"] {
        let record = fs::read_to_string(ledger.join(index)).unwrap();
        assert!(record.len() < 4096);
        assert!(!record.contains("user-private-path"));
    }
    let restored = f.open().undo().unwrap();
    assert_eq!(restored.values().audio.volume, 6);
    assert!(f.raw().starts_with(&first_bytes[..540_000]));
}

#[test]
fn identical_inode_sidecar_hardlinks_and_parent_substitution_are_rejected() {
    let f = Fixture::new();
    let root = f.0.0.join("state");
    fs::create_dir(&root).unwrap();
    let path = root.join("wallpaper.json");
    fs::write(&path, "{}").unwrap();
    let doc = WallpaperDocument::open(&path).unwrap();
    let mut proposed = doc.values().clone();
    proposed.audio.muted = true;
    fs::hard_link(&path, f.0.0.join("hard")).unwrap();
    assert!(doc.commit(&proposed).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "{}");
    fs::rename(&root, f.0.0.join("old")).unwrap();
    fs::create_dir(&root).unwrap();
    fs::write(&path, r#"{"hand":"save"}"#).unwrap();
    assert!(doc.commit(&proposed).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), r#"{"hand":"save"}"#);
    assert_eq!(fs::read_dir(root).unwrap().count(), 1);
}

#[test]
fn individual_playlist_modes_merge_and_undo_by_path_without_crossing_reorders() {
    let f = Fixture::new();
    let initial = r#"{"playlist":{"items":[{"path":"a/1","future":2.0 }, {"path":"b/2","extra":9.23,"mode":"image"}]}}"#;
    f.write(initial);
    let old = f.open();
    let a = changed(&old, |s| s.playlist.items[0].mode = "live".into());
    let b = changed(&old, |s| s.playlist.items[1].mode = "preview".into());
    assert_eq!(b.values().playlist.items[0].mode, "live");
    let back = a.undo().unwrap();
    assert_eq!(back.values().playlist.items[1].mode, "preview");
    assert!(f.raw().contains(r#"{"path":"a/1","future":2.0 }"#));
    let moved = changed(&back, |s| {
        s.move_playlist_item(0, 1);
    });
    assert!(b.undo().is_err());
    assert_eq!(moved.values().playlist.items[0].path, "b/2");
    let mut stale = old.values().clone();
    stale.playlist.items[0].mode = "live".into();
    assert!(old.commit(&stale).is_err());
}
