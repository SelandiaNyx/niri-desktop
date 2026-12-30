//! Playlist rotation, wallpaper selection commands, and smart pause/mute sync methods on
//! [`WallpaperWorker`].
//!
//! ## What This Module Owns
//! - EOF-driven and 30s scheduled playlist advancement (`on_eof_notified`, `on_playlist_tick`,
//!   `advance_playlist_once`).
//! - User/IPC commands (`cycle_next`, `apply_path`, `reload_display`) and compositor/audio/perf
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

use super::helpers::{
    current_unix_ms, dispatch_wallpaper_render_action, sync_wp_controller_prefs_from_disk_if_changed,
};
use super::{WallpaperEnv, WallpaperWorker};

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

    pub(in crate::backend) async fn cycle_next(&mut self, env: &WallpaperEnv<'_>) {
        if self.ephemeral {
            return;
        }
        sync_wp_controller_prefs_from_disk_if_changed(
            &mut self.controller,
            &mut self.last_wp_mtime,
        )
        .await;
        let (next_opt, assets_dir) = {
            let lib = self.library.read().await;
            (
                self.controller
                    .select_next_wallpaper(&lib.items, &WallpaperLibraryFilter::default())
                    .cloned(),
                lib.assets_dir.clone(),
            )
        };
        if let Some(item) = next_opt {
            self.apply_item_and_sync(&item, assets_dir.as_deref(), env, true)
                .await;
        }
    }

    pub(in crate::backend) async fn apply_path(
        &mut self,
        path: &str,
        request: u64,
        env: &WallpaperEnv<'_>,
    ) -> bool {
        if self.ephemeral {
            return false;
        }
        sync_wp_controller_prefs_from_disk_if_changed(
            &mut self.controller,
            &mut self.last_wp_mtime,
        )
        .await;
        self.submit_choice(path, request, env).await
    }

    // Keep disk preferences separate. Only the worker that resolves and
    // submits the selected item knows whether publication is appropriate.
    async fn submit_choice(&mut self, path: &str, request: u64, env: &WallpaperEnv<'_>) -> bool {
        let (item_opt, assets_dir) = self.resolve_item_and_assets(path).await;
        let success = match item_opt {
            Some(item) => {
                self.apply_item_and_sync(&item, assets_dir.as_deref(), env, true)
                    .await
            }
            None => false,
        };
        let _ = self
            .ui_tx
            .send(UiEvent::WallpaperRequestFinished { request, success });
        success
    }

    pub(in crate::backend) async fn reload_display(&mut self, env: &WallpaperEnv<'_>) {
        if self.ephemeral {
            return;
        }
        sync_wp_controller_prefs_from_disk_if_changed(
            &mut self.controller,
            &mut self.last_wp_mtime,
        )
        .await;
        let sel_key = self
            .controller
            .state()
            .effective_selection_for_output(env.primary_output.as_deref())
            .map(|s| s.path.clone());
        let eff_disp = self
            .controller
            .state()
            .effective_display_for_output(sel_key.as_deref(), env.primary_output.as_deref());
        let _ = self.ui_tx.send(UiEvent::WallpaperDisplayUpdated(eff_disp));
        let _ = self.controller.apply_display_live(env.primary_dims).await;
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

    pub(super) async fn advance_playlist_once(&mut self, env: &WallpaperEnv<'_>) -> bool {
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
            return false;
        };
        self.apply_item_and_sync(&next_item, assets_dir.as_deref(), env, true)
            .await
    }

    async fn apply_item_and_sync(
        &mut self,
        item: &WallpaperItem,
        assets_dir: Option<&Path>,
        env: &WallpaperEnv<'_>,
        record_playlist_step: bool,
    ) -> bool {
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
                return false;
            }
        }
        let eff_disp = self.controller.state().effective_display_for_output(
            Some(&item.canonical_key),
            env.primary_output.as_deref(),
        );
        if let Ok(act) = self
            .controller
            .apply_wallpaper_for_output(
                item,
                env.primary_output.as_deref(),
                env.primary_dims,
                assets_dir,
            )
            .await
        {
            // A failed path or rejected load must leave the previous
            // display preferences and playback schedule intact.
            if record_playlist_step {
                self.controller.note_playlist_step(current_unix_ms());
            }
            let _ = self.ui_tx.send(UiEvent::WallpaperDisplayUpdated(eff_disp));
            dispatch_wallpaper_render_action(act, &self.ui_tx);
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
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use niridesk_ipc::PerfMode;
    use niridesk_sys::{AudioController, AudioSnapshot};
    use tokio::sync::mpsc;

    use super::{WallpaperEnv, WallpaperWorker};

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

    #[tokio::test]
    async fn ephemeral_commands_and_sync_hooks_are_noops() {
        let (ui_tx, mut ui_rx) = mpsc::unbounded_channel();
        let mut worker = WallpaperWorker::start(true, &ui_tx);
        let audio = AudioController::new(false);
        let snap = AudioSnapshot::default();
        let env = test_env(&audio, &snap);

        worker.cycle_next(&env).await;
        worker.apply_path("/does/not/matter.png", 1, &env).await;
        worker.reload_display(&env).await;
        worker.sync_on_outputs_changed(true, &env).await;
        worker.sync_on_niri_live(true, &env).await;
        worker.sync_on_audio_snap(&env).await;
        worker.sync_on_perf_applied(&env).await;
        worker.shutdown().await;

        assert!(ui_rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn unavailable_choice_emits_only_its_reply_without_touching_the_display() {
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
        assert!(!worker.submit_choice(&key, 73, &env).await);
        assert!(matches!(
            ui_rx.try_recv(),
            Ok(crate::state::UiEvent::WallpaperRequestFinished {
                request: 73,
                success: false
            })
        ));
        assert!(ui_rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn advance_playlist_once_returns_false_when_library_is_empty() {
        let (ui_tx, mut ui_rx) = mpsc::unbounded_channel();
        let mut worker = WallpaperWorker::start(true, &ui_tx);
        let audio = AudioController::new(false);
        let snap = AudioSnapshot::default();

        assert!(!worker.advance_playlist_once(&test_env(&audio, &snap)).await);
        assert!(ui_rx.try_recv().is_err());
    }
}
