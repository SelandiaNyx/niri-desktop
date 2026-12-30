//! Playlist rotation, wallpaper selection commands, and smart pause/mute sync methods on
//! [`WallpaperWorker`].
//!
//! ## What This Module Owns
//! - EOF-driven and 30s scheduled playlist advancement (`on_eof_notified`, `on_playlist_tick`,
//!   `advance_playlist_once`).
//! - Compositor/audio/perf
//!   reactors (`sync_on_outputs_changed`, `sync_on_niri_live`, `sync_on_audio_snap`,
//!   `sync_on_perf_applied`).
//! - Shared `apply_item_and_sync` helper keeping display updates, smart pause, and smart mute
//!   consistent after every wallpaper transition.
//!
//! ## What This Module Does NOT Own
//! - Boot scan application or 1Hz health retries (`lifecycle.rs`).
//! - `niridesk-stage` & `niridesk-wallpaperd` IPC forwarding (`stage_bridge.rs`).
//! - `wallpaper.json` mtime-guarded reload (`fs_safe` bounded reads) or disk resolution
//!   (`helpers.rs`).

use std::path::Path;

use niridesk_sys::{WallpaperItem, WallpaperLibraryFilter};

use crate::state::UiEvent;

use super::helpers::{current_unix_ms, sync_wp_controller_prefs_from_disk_if_changed};
use super::{WallpaperEnv, WallpaperWorker};

use niridesk_ipc::WallpaperResult as Selection;

impl WallpaperWorker {
    /// Instant zero-latency playlist advancement when `niridesk-wallpaperd` pushes `VideoEof`.
    pub(in crate::backend) async fn on_eof_notified(&mut self, env: &WallpaperEnv<'_>) {
        sync_wp_controller_prefs_from_disk_if_changed(
            &mut self.controller,
            &mut self.last_wp_mtime,
        )
        .await;
        if self.controller.poll_video_playback_finished().await {
            self.advance_playlist_once(env).await;
        }
    }

    /// 30s playlist scheduler tick: picks up Studio playlist edits and rotates due wallpapers.
    pub(in crate::backend) async fn on_playlist_tick(&mut self, env: &WallpaperEnv<'_>) {
        let prev_finite = self.controller.state().playlist.is_finite_playback();
        sync_wp_controller_prefs_from_disk_if_changed(
            &mut self.controller,
            &mut self.last_wp_mtime,
        )
        .await;
        if self.controller.state().playlist.is_finite_playback() != prev_finite {
            let _ = self.controller.apply_display_live(env.primary_dims).await;
        }

        let now_ms = current_unix_ms();
        let (next_item_opt, assets_dir) = {
            let lib = self.library.read().await;
            (
                self.controller
                    .poll_playlist_due(now_ms, &lib.items, &WallpaperLibraryFilter::default())
                    .cloned(),
                lib.assets_dir.clone(),
            )
        };
        if let Some(next_item) = next_item_opt {
            self.apply_item_and_sync(&next_item, assets_dir.as_deref(), env, false)
                .await;
        }
    }

    pub(in crate::backend) async fn sync_on_outputs_changed(
        &mut self,
        dims_changed: bool,
        env: &WallpaperEnv<'_>,
    ) {
        if self.ephemeral {
            return;
        }
        if dims_changed && self.controller.has_external_renderer() {
            let _ = self.controller.apply_display_live(env.primary_dims).await;
        }
        let _ = self
            .controller
            .sync_smart_pause(env.occluded, env.perf_mode, env.gaming_pause_wallpaper)
            .await;
    }

    pub(in crate::backend) async fn sync_on_niri_live(
        &mut self,
        perf_transitioned: bool,
        env: &WallpaperEnv<'_>,
    ) {
        if self.ephemeral {
            return;
        }
        if perf_transitioned {
            let _ = self
                .controller
                .sync_smart_mute(
                    env.audio,
                    env.audio_snap,
                    env.perf_mode,
                    env.gaming_mute_wallpaper,
                )
                .await;
        }
        sync_wp_controller_prefs_from_disk_if_changed(
            &mut self.controller,
            &mut self.last_wp_mtime,
        )
        .await;
        let _ = self
            .controller
            .sync_smart_pause(env.occluded, env.perf_mode, env.gaming_pause_wallpaper)
            .await;
    }

    pub(in crate::backend) async fn sync_on_audio_snap(&mut self, env: &WallpaperEnv<'_>) {
        if self.ephemeral {
            return;
        }
        sync_wp_controller_prefs_from_disk_if_changed(
            &mut self.controller,
            &mut self.last_wp_mtime,
        )
        .await;
        let _ = self
            .controller
            .sync_smart_mute(
                env.audio,
                env.audio_snap,
                env.perf_mode,
                env.gaming_mute_wallpaper,
            )
            .await;
    }

    pub(in crate::backend) async fn sync_on_perf_applied(&mut self, env: &WallpaperEnv<'_>) {
        if self.ephemeral {
            return;
        }
        let _ = self
            .controller
            .sync_smart_pause(env.occluded, env.perf_mode, env.gaming_pause_wallpaper)
            .await;
        let _ = self
            .controller
            .sync_smart_mute(
                env.audio,
                env.audio_snap,
                env.perf_mode,
                env.gaming_mute_wallpaper,
            )
            .await;
    }

    pub(super) async fn advance_playlist_once(&mut self, env: &WallpaperEnv<'_>) -> Selection {
        let (next_item_opt, assets_dir) = {
            let lib = self.library.read().await;
            (
                self.controller
                    .select_next_wallpaper(&lib.items, &WallpaperLibraryFilter::default())
                    .cloned(),
                lib.assets_dir.clone(),
            )
        };
        let Some(next_item) = next_item_opt else {
            return Selection::Empty;
        };
        self.apply_item_and_sync(&next_item, assets_dir.as_deref(), env, true)
            .await
    }

    pub(super) async fn apply_item_and_sync(
        &mut self,
        item: &WallpaperItem,
        assets_dir: Option<&Path>,
        env: &WallpaperEnv<'_>,
        record_playlist_step: bool,
    ) -> Selection {
        // A cached choice or playlist entry may belong to a removed
        // volume. Refuse it before a GTK fallback can replace the current
        // background with an empty preview.
        if matches!(
            item.kind,
            niridesk_sys::WallpaperKind::Image | niridesk_sys::WallpaperKind::Video
        ) {
            let path = item.media_path.clone();
            if !tokio::task::spawn_blocking(move || path.is_file())
                .await
                .unwrap_or(false)
            {
                return Selection::Failed;
            }
        }
        let eff_disp = self
            .controller
            .state()
            .effective_display_for_output(Some(&item.canonical_key), env.primary_output.as_deref());
        let action = self
            .apply_checked(
                item,
                env.global_target(item.kind),
                env.primary_dims,
                assets_dir,
            )
            .await;
        match &action {
            Err(niridesk_sys::WallpaperError::RendererBusy) => return Selection::Blocked,
            Err(niridesk_sys::WallpaperError::RendererUnconfirmed) => {
                return Selection::Unconfirmed;
            }
            Err(niridesk_sys::WallpaperError::RendererRejected) => return Selection::Failed,
            _ => {}
        }
        if let Ok(act) = action {
            // A failed path or rejected load must leave the previous
            // display preferences and playback schedule intact.
            if record_playlist_step {
                self.controller.note_playlist_step(current_unix_ms());
            }
            let _ = self.ui_tx.send(UiEvent::WallpaperDisplayUpdated(eff_disp));
            act.publish(&self.ui_tx);
            let _ = self
                .controller
                .sync_smart_pause(env.occluded, env.perf_mode, env.gaming_pause_wallpaper)
                .await;
            let _ = self
                .controller
                .sync_smart_mute(
                    env.audio,
                    env.audio_snap,
                    env.perf_mode,
                    env.gaming_mute_wallpaper,
                )
                .await;
            return Selection::Accepted;
        }
        Selection::Failed
    }
}

#[cfg(test)]
mod tests {
    use niridesk_ipc::PerfMode;
    use niridesk_sys::{AudioController, AudioSnapshot};
    use tokio::sync::mpsc;

    use super::{Selection, WallpaperEnv, WallpaperWorker};
    use crate::state::WallpaperChoice;

    fn test_env<'a>(audio: &'a AudioController, audio_snap: &'a AudioSnapshot) -> WallpaperEnv<'a> {
        WallpaperEnv {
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
}
