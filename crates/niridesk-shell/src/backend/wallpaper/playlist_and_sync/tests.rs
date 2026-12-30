//! Test playlist decisions and display synchronization with isolated media.
//! The tests keep the original selection on stale or failed lookups.

use niridesk_ipc::PerfMode;
use niridesk_sys::{AudioController, AudioSnapshot};
use tokio::sync::mpsc;

use super::{Selection, WallpaperEnv, WallpaperWorker};
use crate::state::WallpaperChoice;

fn test_env<'a>(audio: &'a AudioController, audio_snap: &'a AudioSnapshot) -> WallpaperEnv<'a> {
    WallpaperEnv {
        connected: Vec::new(),
        primary_output: Some("DP-1".to_string()),
        primary_dims: Some((2560, 1440)),
        occluded: false,
        perf_mode: PerfMode::Balanced,
        gaming_pause_wallpaper: true,
        gaming_mute_wallpaper: true,
        audio,
        audio_snap,
    }
}

#[test]
fn primary_geometry_never_narrows_a_desktop_video_to_one_output() {
    let audio = AudioController::new(false);
    let snap = AudioSnapshot::default();
    let env = test_env(&audio, &snap);
    assert!(env.primary_output.is_some());
    assert_eq!(env.global_target(niridesk_sys::WallpaperKind::Video), None);
    assert_eq!(
        env.global_target(niridesk_sys::WallpaperKind::Image),
        env.primary_output.as_deref()
    );
}

#[tokio::test]
async fn ephemeral_commands_and_sync_hooks_are_noops() {
    let (ui_tx, mut ui_rx) = mpsc::unbounded_channel();
    let mut worker = WallpaperWorker::start(true, &ui_tx);
    let audio = AudioController::new(false);
    let snap = AudioSnapshot::default();
    let env = test_env(&audio, &snap);

    worker
        .select(WallpaperChoice::Next { catalog: None }, 1, None, &env)
        .await;
    worker
        .select(
            WallpaperChoice::Path("/does/not/matter.png".into()),
            2,
            None,
            &env,
        )
        .await;
    assert_eq!(worker.reload_display(&env).await, Selection::Unconfirmed);
    worker.sync_on_outputs_changed(true, &env).await;
    worker.sync_on_niri_live(true, &env).await;
    worker.sync_on_audio_snap(&env).await;
    worker.sync_on_perf_applied(&env).await;
    worker.shutdown().await;

    assert!(ui_rx.try_recv().is_err());
}

#[tokio::test]
async fn an_expired_request_completes_only_its_gtk_generation() {
    let (ui_tx, mut ui_rx) = mpsc::unbounded_channel();
    let mut worker = WallpaperWorker::start(true, &ui_tx);
    // Keep the inert controller, no boot scan, no path lookup and no
    // connections. Only reach the worker's expired-queue guard.
    worker.ephemeral = false;
    let (tx, rx) = tokio::sync::oneshot::channel();
    drop(rx);
    let audio = AudioController::new(false);
    let snap = AudioSnapshot::default();
    worker
        .select(
            WallpaperChoice::Next { catalog: None },
            61,
            Some(tx),
            &test_env(&audio, &snap),
        )
        .await;
    assert!(matches!(
        ui_rx.try_recv(),
        Ok(crate::state::UiEvent::WallpaperRequestFinished {
            request: 61,
            result: Selection::Unconfirmed
        })
    ));
    assert!(ui_rx.try_recv().is_err());
    assert!(worker.controller.state().selection.is_none());
    assert!(worker.last_wp_mtime.is_none());
}

#[tokio::test]
async fn unavailable_choice_does_not_touch_the_display() {
    let (ui_tx, mut ui_rx) = mpsc::unbounded_channel();
    let mut worker = WallpaperWorker::start(true, &ui_tx);
    let audio = AudioController::new(false);
    let snap = AudioSnapshot::default();
    let env = test_env(&audio, &snap);
    let dir = niridesk_sys::fs_safe::sockets::SocketWorkspace::new().unwrap();
    let missing = dir.path().join("detached-volume.mp4");
    // Simulate a stale cached item without using desktop preferences.
    std::fs::write(&missing, b"sample").unwrap();
    let item = super::super::helpers::resolve_wallpaper_item_from_disk(
        missing.to_str().unwrap(),
        worker.controller.state(),
    )
    .unwrap();
    let key = item.canonical_key.clone();
    worker.library.write().await.items.push(item);
    std::fs::remove_file(missing).unwrap();
    assert_eq!(
        worker.submit_choice(WallpaperChoice::Path(key), &env).await,
        Selection::Failed
    );
    assert!(ui_rx.try_recv().is_err());
}

#[tokio::test]
async fn legacy_next_never_expands_an_explicit_queue_to_a_cached_directory() {
    let (ui_tx, mut ui_rx) = mpsc::unbounded_channel();
    let mut worker = WallpaperWorker::start(true, &ui_tx);
    worker
        .controller
        .state_mut()
        .toggle_playlist_item("/virtual/absent.mp4", "live");
    let audio = AudioController::new(false);
    let snap = AudioSnapshot::default();
    let choice = WallpaperChoice::Next {
        catalog: Some("catalog-id".to_owned()),
    };
    assert_eq!(
        worker.submit_choice(choice, &test_env(&audio, &snap)).await,
        Selection::Empty
    );
    assert!(ui_rx.try_recv().is_err());
}

#[tokio::test]
async fn rotation_needs_an_acknowledged_source_and_old_reload_cannot_restore_pins() {
    use niridesk_sys::fs_safe::transaction::PrivateStage;
    use niridesk_sys::{WallpaperBackendController, WallpaperSelectionEntry};

    let dir = PrivateStage::in_runtime("worker-program").unwrap();
    let (ui_tx, mut ui_rx) = mpsc::unbounded_channel();
    let mut worker = WallpaperWorker::start(true, &ui_tx);
    worker.controller =
        WallpaperBackendController::new(dir.path().join("state.json"), Default::default());
    worker.controller.set_stage_enabled(false);
    let audio = AudioController::new(false);
    let snap = AudioSnapshot::default();
    let env = test_env(&audio, &snap);
    let empty = worker.controller.read_preferences().await.unwrap();
    let mut draft = empty.values().clone();
    draft.playlist.enabled = true;
    draft.playlist.trigger = "finished".into();
    draft.selection = Some(WallpaperSelectionEntry {
        path: "/virtual/source.mp4".into(),
        mode: "live".into(),
        fallback: None,
    });
    let doc = empty.commit_reviewed(&draft).unwrap();
    worker.controller.adopt_preferences(doc.clone()).unwrap();
    assert!(!worker.rotation_ready(&env, None).await);
    worker.ephemeral = false;
    assert!(!worker.rotation_ready(&env, None).await);
    worker.remember_presentation();
    assert!(worker.rotation_ready(&env, None).await);
    worker.topology.defer_boot();
    assert!(!worker.rotation_ready(&env, None).await);
    worker.topology.installed();
    draft.set_output_wallpaper("virtual", draft.selection.clone());
    let pinned = doc.commit_reviewed(&draft).unwrap();
    assert!(!worker.rotation_ready(&env, None).await);
    worker.controller.adopt_preferences(pinned.clone()).unwrap();
    assert_eq!(worker.reload_display(&env).await, Selection::Independent);
    assert!(pinned.is_current().unwrap());
    assert!(ui_rx.try_recv().is_err());
}

#[tokio::test]
async fn queued_project_is_rechecked_even_if_the_old_media_still_exists() {
    use niridesk_sys::fs_safe::transaction::PrivateStage;
    use std::path::Path;

    let mut dir = PrivateStage::in_runtime("worker-project").unwrap();
    for name in ["first.mp4", "second.mp4"] {
        dir.create_input(Path::new(name), b"fixture").unwrap();
    }
    dir.create_input(
        Path::new("project.json"),
        br#"{"type":"video","file":"first.mp4"}"#,
    )
    .unwrap();
    let (ui_tx, mut ui_rx) = mpsc::unbounded_channel();
    let mut worker = WallpaperWorker::start(true, &ui_tx);
    let item = super::super::helpers::resolve_wallpaper_item_from_disk(
        dir.path().to_str().unwrap(),
        worker.controller.state(),
    )
    .unwrap();
    assert!(item.media_path.is_file());
    worker.library.write().await.items.push(item.clone());
    std::fs::write(
        dir.path().join("project.json"),
        br#"{"type":"video","file":"second.mp4"}"#,
    )
    .unwrap();
    let audio = AudioController::new(false);
    let snap = AudioSnapshot::default();
    let env = test_env(&audio, &snap);
    assert_eq!(
        worker.apply_playlist_item(&item, &env, true).await,
        Selection::Failed
    );
    assert!(ui_rx.try_recv().is_err());
}

#[tokio::test]
async fn advance_playlist_once_reports_an_empty_library() {
    let (ui_tx, mut ui_rx) = mpsc::unbounded_channel();
    let mut worker = WallpaperWorker::start(true, &ui_tx);
    let audio = AudioController::new(false);
    let snap = AudioSnapshot::default();

    assert_eq!(
        worker.advance_playlist_once(&test_env(&audio, &snap)).await,
        Selection::Empty
    );
    assert!(ui_rx.try_recv().is_err());
}
