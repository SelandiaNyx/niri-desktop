//! Startup, deferred monitor discovery and renderer health. Boot reads
//! the document again after scanning and uses the same selection checks
//! as a reviewed apply. Only missing sources are eligible for a bounded
//! retry. An uncertain submission is never replayed by the boot clock.

use niridesk_ipc::WallpaperResult;
use niridesk_sys::{wallpaper_engine::RuntimeLayout, scan_wallpaper_library};

use crate::state::UiEvent;

use super::{WallpaperEnv, WallpaperWorker};

impl WallpaperWorker {
    /// Apply persisted wallpaper selection once the initial background library scan completes.
    pub(in crate::backend) async fn on_boot_scan_ready(&mut self, env: &WallpaperEnv<'_>) {
        self.boot_done = true;
        if self.ephemeral {
            self.boot_retry_left = 0;
            self.preview_boot(env).await;
            return;
        }
        self.boot_saved(env).await;
    }

    /// A scan is a catalog hint, never authorization to replay a previously
    /// selected video. Reopen after every wait, including delayed mounts and
    /// hotplug. A failed read cannot fall back to old unmuted preferences.
    pub(super) async fn boot_saved(&mut self, env: &WallpaperEnv<'_>) {
        let retries = std::mem::take(&mut self.boot_retry_left);
        let Ok(document) = self.controller.read_preferences().await else {return};
        if self.controller.adopt_preferences(document.clone()).is_err() {
            return;
        }
        if !RuntimeLayout::requested(&document) && document.values().selection.is_none() {
            self.topology.installed();
            return;
        }
        if !self.topology.ready_for_boot(&env.connected) {
            return;
        }
        self.prepare_policy(env);
        if RuntimeLayout::requested(&document) {
            match self.install_layout(&document, env).await {
                Ok(_) => {}
                Err(niridesk_sys::WallpaperError::OutputTopologyPending) => self.topology.defer_boot(),
                Err(_) => {
                    self.topology.installed();
                    tracing::warn!("saved layout could not be confirmed at startup");
                }
            }
            return;
        }
        self.topology.installed();
        match self.apply_saved(&document, false, env).await {
            Ok(_) => {}
            Err(WallpaperResult::Empty) => {
                self.boot_retry_left = retries;
            }
            Err(_) => tracing::warn!("saved wallpaper could not be confirmed at startup"),
        }
    }

    /// Tests and ephemeral sessions may preview a known still image. This
    /// path has no socket, persistent configuration or media player.
    async fn preview_boot(&mut self, env: &WallpaperEnv<'_>) {
        let Some(sel) = self.controller.state()
            .effective_selection_for_output(env.primary_output.as_deref())
            .filter(|s| matches!(s.mode.as_str(), "image" | "preview") && !s.path.is_empty())
        else {return};
        let lib = self.library.read().await;
        let Some(item) = super::find_wallpaper_item_in_library(&sel.path, &lib)
            .filter(|item| item.kind == niridesk_sys::WallpaperKind::Image)
        else {return};
        let display = self.controller.state().effective_display_for_output(
            Some(&item.canonical_key), env.primary_output.as_deref());
        let _ = self.ui_tx.send(UiEvent::WallpaperDisplayUpdated(display));
        let _ = self.ui_tx.send(UiEvent::WallpaperBackdropUpdated {
            image_path: Some(item.media_path), external_active: false, fallback_notice: None,
        });
    }

    /// 1Hz health check: retries late-mounted volumes at boot, reaps exited renderers, applies
    /// live auto-fit once mpv reports decoded dimensions, and advances finished finite videos.
    pub(in crate::backend) async fn on_health_tick(&mut self, env: &WallpaperEnv<'_>) {
        self.recover_outputs(env).await;
        // Retry late-mounted volumes (e.g. `/mnt/games`) right after reboot if live selection failed initial scan.
        if self.boot_done && self.boot_retry_left > 0 && !self.controller.has_external_renderer() {
            self.retry_boot_selection(env).await;
        }

        let mut advance_on_video_finish = false;
        if let Some((fallback, clean_video_eof)) =
            self.controller.poll_external_renderer_exited_with_status()
        {
            self.presented = None;
            if clean_video_eof
                && self.controller.state().playlist.is_finite_playback()
                && !self.controller.suppress_rotation()
            {
                advance_on_video_finish = true;
            } else {
                let _ = self.ui_tx.send(UiEvent::WallpaperBackdropUpdated {
                    image_path: fallback,
                    external_active: false,
                    fallback_notice: None,
                });
            }
        } else if self.controller.has_external_renderer() {
            let _ = self
                .controller
                .sync_smart_pause(env.occluded, env.perf_mode, env.gaming_pause_wallpaper)
                .await;
            if self.controller.poll_video_playback_finished().await {
                advance_on_video_finish = true;
            }
        }

        if advance_on_video_finish {
            self.advance_finished(env).await;
        }

        if self.controller.poll_stage_rail_exited() {
            tracing::warn!(
                "niridesk-stage --role full exited unexpectedly; falling back to GTK4 SpatialRailSurface"
            );
            let _ = self
                .ui_tx
                .send(UiEvent::StageRailStateChanged { active: false });
        }
    }

    async fn retry_boot_selection(&mut self, env: &WallpaperEnv<'_>) {
        self.boot_retry_left = self.boot_retry_left.saturating_sub(1);
        let retry_state = self.controller.state().clone();
        if let Ok(scanned) =
            tokio::task::spawn_blocking(move || scan_wallpaper_library(&retry_state, &[])).await
        {
            *self.library.write().await = scanned;
        }
        self.boot_saved(env).await;
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use niridesk_ipc::PerfMode;
    use niridesk_sys::{
        AspectCategory, AudioController, AudioSnapshot, WallpaperItem, WallpaperKind,
        WallpaperResolution, WallpaperSelectionEntry, WallpaperSource,
    };
    use tokio::sync::mpsc;

    use crate::state::UiEvent;

    use super::{WallpaperEnv, WallpaperWorker};

    fn test_env<'a>(audio: &'a AudioController, audio_snap: &'a AudioSnapshot) -> WallpaperEnv<'a> {
        WallpaperEnv {
            connected: Vec::new(),
            primary_output: Some("eDP-1".to_string()),
            primary_dims: Some((1920, 1080)),
            occluded: false,
            perf_mode: PerfMode::Balanced,
            gaming_pause_wallpaper: true,
            gaming_mute_wallpaper: true,
            audio,
            audio_snap,
        }
    }

    fn sample_item(key: &str, media_path: PathBuf) -> WallpaperItem {
        WallpaperItem {
            id: "0123456789abcdef".to_string(),
            workshop_id: None,
            title: "TestWall".to_string(),
            kind: WallpaperKind::Image,
            source: WallpaperSource::Local,
            canonical_key: key.to_string(),
            project_dir: None,
            media_path,
            preview_path: None,
            tags: Vec::new(),
            resolution: WallpaperResolution::Unknown,
            dimensions: None,
            aspect: AspectCategory::Standard16x9,
            content_rating: "Everyone".to_string(),
            favorite: false,
            file_size_bytes: 0,
            modified_unix_secs: 0,
        }
    }

    #[tokio::test]
    async fn ephemeral_boot_scan_ready_with_empty_selection_emits_nothing() {
        let (ui_tx, mut ui_rx) = mpsc::unbounded_channel();
        let mut worker = WallpaperWorker::start(true, &ui_tx);
        let audio = AudioController::new(false);
        let snap = AudioSnapshot::default();

        worker.on_boot_scan_ready(&test_env(&audio, &snap)).await;

        assert!(worker.boot_done);
        assert_eq!(worker.boot_retry_left, 0);
        assert!(ui_rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn ephemeral_boot_scan_ready_applies_library_hit_to_gtk_backdrop() {
        let (ui_tx, mut ui_rx) = mpsc::unbounded_channel();
        let mut worker = WallpaperWorker::start(true, &ui_tx);
        let media = PathBuf::from("/virtual/test-wallpaper.png");
        let key = "lib-boot-key";

        worker.controller.state_mut().selection = Some(WallpaperSelectionEntry {
            path: key.to_string(),
            mode: "preview".to_string(),
            fallback: None,
        });
        worker
            .library
            .write()
            .await
            .items
            .push(sample_item(key, media.clone()));

        let audio = AudioController::new(false);
        let snap = AudioSnapshot::default();
        worker.on_boot_scan_ready(&test_env(&audio, &snap)).await;

        assert!(worker.boot_done);
        assert_eq!(worker.boot_retry_left, 0);
        assert!(matches!(
            ui_rx.try_recv(),
            Ok(UiEvent::WallpaperDisplayUpdated(_))
        ));
        assert!(matches!(
            ui_rx.try_recv(),
            Ok(UiEvent::WallpaperBackdropUpdated {
                image_path: Some(p),
                external_active: false,
                fallback_notice: None,
            }) if p == media
        ));
        assert!(ui_rx.try_recv().is_err());
    }
}
