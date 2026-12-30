//! Disposable JSON fixtures for replay identity and interrupted handoffs.
//! No real display, external process, home directory or live wallpaper.

use super::*;
use crate::fs_safe::transaction::PrivateStage;
use crate::wallpaper_engine::WallpaperStateFile;
use std::fs;

#[tokio::test]
async fn only_a_confirmed_choice_can_update_its_reviewed_selection() {
    let dir = PrivateStage::in_runtime("persist-choice").unwrap();
    let path = dir.path().join("wallpaper.json");
    let mut controller = WallpaperBackendController::new(&path, WallpaperStateFile::default());
    assert!(controller.persist_selection().await.is_err());
    assert!(!path.exists());
    let source = r#"{"opaque":12345678901234567890123,"paused":false, "auto_pause_reasons":[]}"#;
    fs::write(&path, source).unwrap();
    let first = controller.read_preferences().await.unwrap();
    assert_eq!(
        first.revision(),
        WallpaperDocument::open(&path).unwrap().revision()
    );
    controller.adopt_preferences(first.clone()).unwrap();
    controller.record_selection("chosen".into(), "live", None);
    controller.state.auto_pause_reasons.push("lock".into());
    controller.state.paused = true;
    controller.state.audio.volume = 33;
    let revision = controller.persist_selection().await.unwrap();
    let doc = WallpaperDocument::open(&path).unwrap();
    assert_ne!(revision, first.revision());
    assert_eq!(revision, doc.revision());
    assert!(!doc.values().paused);
    assert!(doc.values().auto_pause_reasons.is_empty());
    assert_eq!(doc.values().audio, first.values().audio);
    assert_eq!(doc.values().selection, controller.state.selection);
    assert!(
        fs::read_to_string(&path)
            .unwrap()
            .contains("12345678901234567890123")
    );
    assert_eq!(controller.persist_selection().await.unwrap(), revision);
    doc.undo().unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), source);
    assert!(controller.persist_selection().await.is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), source);
}

#[tokio::test]
async fn equal_replacement_and_foreign_root_do_not_renew_a_review() {
    let dir = PrivateStage::in_runtime("review-choice").unwrap();
    let path = dir.path().join("wallpaper.json");
    let other = dir.path().join("unrelated.json");
    let mut controller = WallpaperBackendController::new(&path, WallpaperStateFile::default());
    let view = controller.read_preferences().await.unwrap();
    let foreign = WallpaperDocument::open(&other).unwrap();
    assert_ne!(view.revision(), foreign.revision());
    assert!(controller.adopt_preferences(foreign).is_err());
    fs::write(
        &path,
        br#"{"manual_paused":true,"auto_pause_reasons":["old"]}"#,
    )
    .unwrap();
    let first = controller.read_preferences().await.unwrap();
    controller.adopt_preferences(first.clone()).unwrap();
    assert!(controller.state.paused);
    assert!(controller.state.auto_pause_reasons.is_empty());
    controller.state.auto_pause_reasons.push("lock".into());
    controller.adopt_preferences(first.clone()).unwrap();
    assert_eq!(controller.state.auto_pause_reasons, ["lock"]);
    fs::copy(&path, &other).unwrap();
    fs::rename(&other, &path).unwrap();
    assert_ne!(
        first.revision(),
        controller.read_preferences().await.unwrap().revision()
    );
    controller.record_selection("stale".into(), "live", None);
    assert!(controller.persist_selection().await.is_err());
    assert!(
        WallpaperDocument::open(&path)
            .unwrap()
            .values()
            .selection
            .is_none()
    );
}

#[test]
fn a_layout_cannot_silently_adopt_an_external_global_source_even_on_noop_or_undo() {
    let dir = PrivateStage::in_runtime("review-layout").unwrap();
    let path = dir.path().join("wallpaper.json");
    let initial = WallpaperDocument::open(&path).unwrap();
    let mut values = initial.values().clone();
    values.audio.volume = 55;
    let reviewed = initial.commit_reviewed(&values).unwrap();
    assert_eq!(reviewed.undo_preview().unwrap(), *initial.values());
    let mut changed = reviewed.values().clone();
    changed.selection = Some(crate::wallpaper_engine::WallpaperSelectionEntry {
        path: "other".into(),
        mode: "live".into(),
        fallback: None,
    });
    let latest = reviewed.commit(&changed).unwrap();
    assert!(reviewed.commit_reviewed(&values).is_err());
    values.manual_paused = true;
    assert!(reviewed.commit_reviewed(&values).is_err());
    assert!(reviewed.undo_reviewed().is_err());
    assert!(latest.is_current().unwrap());
    assert_eq!(latest.undo_reviewed().unwrap().values(), reviewed.values());
}

#[test]
fn rotation_checks_sources_policy_and_each_active_extension_map() {
    let base = WallpaperStateFile::default();
    let mismatch = |edit: fn(&mut WallpaperStateFile)| {
        let mut changed = base.clone();
        edit(&mut changed);
        assert!(!same_program(&base, &changed));
    };
    mismatch(|s| s.selection = Some(Default::default()));
    mismatch(|s| s.playlist.enabled = !s.playlist.enabled);
    mismatch(|s| s.playlist.trigger = "finished".into());
    mismatch(|s| {
        s.toggle_playlist_item("/virtual/clip.mp4", "live");
    });
    mismatch(|s| s.roots.push("/virtual/other".into()));
    mismatch(|s| s.assets = Some("/virtual/other".into()));
    mismatch(|s| s.rating_filter.mature = !s.rating_filter.mature);
    mismatch(|s| s.engine.auto_mute = !s.engine.auto_mute);
    mismatch(|s| s.display.mode = "different".into());
    mismatch(|s| {
        s.outputs.insert("virtual".into(), Default::default());
    });
    for key in ["wallpaper_properties", "scene_properties"] {
        let mut changed = base.clone();
        changed.extra.insert(key.into(), serde_json::json!({}));
        assert!(!same_program(&base, &changed));
    }
}

#[tokio::test]
async fn rotation_rebases_favorites_but_never_resumes_or_weakens_limits() {
    let dir = PrivateStage::in_runtime("rotation").unwrap();
    let path = dir.path().join("state.json");
    let mut ctl = WallpaperBackendController::new(&path, WallpaperStateFile::default());
    assert!(!ctl.confirm_rotation(None).await);
    let empty = ctl.read_preferences().await.unwrap();
    let mut program = empty.values().clone();
    program.playlist.enabled = true;
    program.playlist.trigger = "finished".into();
    program.audio.muted = true;
    program.audio.volume = 7;
    let active = empty.commit_reviewed(&program).unwrap();
    ctl.adopt_preferences(active).unwrap();
    assert!(ctl.confirm_rotation(None).await);

    let mut metadata = program.clone();
    metadata.audio.muted = false;
    metadata.audio.volume = 85;
    metadata.favorites.push("/virtual/other".into());
    metadata
        .extra
        .insert("editor".into(), serde_json::json!({"panel":42}));
    // Simulate an external editor, including an extension key the Studio
    // writer preserves but is not authorized to introduce itself.
    fs::write(&path, serde_json::to_vec(&metadata).unwrap()).unwrap();
    let updated = ctl.read_preferences().await.unwrap();
    let before = ctl.reviewed().unwrap().revision();
    assert!(!ctl.confirm_rotation(Some(1)).await);
    assert!(!ctl.confirm_rotation(Some(2)).await);
    assert_eq!(ctl.reviewed().unwrap().revision(), before);
    assert!(ctl.confirm_rotation(Some(u64::MAX)).await);
    assert_eq!(ctl.state.audio, program.audio);
    assert_eq!(ctl.reviewed().unwrap().revision(), updated.revision());
    ctl.record_selection("/virtual/second".into(), "preview", None);
    ctl.persist_selection().await.unwrap();
    let latest = ctl.read_preferences().await.unwrap();
    metadata.selection.clone_from(&ctl.state.selection);
    assert_eq!(latest.values(), &metadata);

    let mut pending = metadata.clone();
    pending.playlist.enabled = false;
    pending.audio.volume = 4;
    let saved = latest.commit_reviewed(&pending).unwrap();
    assert!(!ctl.confirm_rotation(None).await);
    assert_eq!(ctl.reviewed().unwrap().revision(), latest.revision());
    assert!(ctl.state.playlist.enabled);
    assert!(ctl.state.audio.muted);
    assert_eq!(ctl.state.audio.volume, 4);
    assert!(saved.is_current().unwrap());

    metadata.manual_paused = true;
    let paused = saved.commit_reviewed(&metadata).unwrap();
    assert!(!ctl.confirm_rotation(None).await);
    assert!(ctl.is_effectively_paused());
    metadata.manual_paused = false;
    let resumed = paused.commit_reviewed(&metadata).unwrap();
    assert!(!ctl.confirm_rotation(None).await);
    ctl.adopt_preferences(resumed).unwrap();
    assert!(ctl.confirm_rotation(None).await);
    fs::write(&path, b"{").unwrap();
    assert!(!ctl.confirm_rotation(None).await);
}

#[tokio::test]
async fn rotation_cannot_rebind_the_same_file_inside_a_replaced_directory() {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};

    let dir = PrivateStage::in_runtime("rotation-parent").unwrap();
    let home = dir.path().join("state");
    let old = dir.path().join("former");
    let path = home.join("wallpaper.json");
    let create = || fs::DirBuilder::new().mode(0o700).create(&home).unwrap();
    create();
    let mut ctl = WallpaperBackendController::new(&path, WallpaperStateFile::default());
    let empty = ctl.read_preferences().await.unwrap();
    let mut program = empty.values().clone();
    program.playlist.enabled = true;
    program.playlist.trigger = "finished".into();
    let accepted = empty.commit_reviewed(&program).unwrap();
    ctl.adopt_preferences(accepted.clone()).unwrap();
    assert!(ctl.confirm_rotation(None).await);
    let file_id = path.metadata().unwrap().ino();

    fs::rename(&home, &old).unwrap();
    create();
    fs::rename(old.join("wallpaper.json"), &path).unwrap();
    assert_eq!(file_id, path.metadata().unwrap().ino());
    let replacement = ctl.read_preferences().await.unwrap();
    assert_eq!(replacement.values(), accepted.values());
    assert!(!accepted.same_scope(&replacement));
    assert!(!ctl.confirm_rotation(None).await);
    assert_eq!(ctl.reviewed().unwrap().revision(), accepted.revision());
    assert!(replacement.is_current().unwrap());
    ctl.adopt_preferences(replacement).unwrap();
    assert!(ctl.confirm_rotation(None).await);
}
