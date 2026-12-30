//! Boot wallpaper application and 1Hz health-monitoring methods on [`WallpaperWorker`].
//!
//! ## What This Module Owns
//! - [`WallpaperWorker::on_boot_scan_ready`]: applies the persisted selection after the initial
//!   background library scan finishes, falling back to the GTK4 backdrop on static image errors
//!   or in ephemeral test sessions.
//! - [`WallpaperWorker::on_health_tick`]: retries late-mounted volumes at boot, reaps exited
//!   external renderers, applies smart pause, advances finite videos on EOF, and reports
//!   unexpected `niridesk-stage --role full` exits.
//!
//! ## What This Module Does NOT Own
//! - Playlist scheduling, manual selection commands, or smart mute/pause sync triggers
//!   (`playlist_and_sync.rs`).
//! - `niridesk-stage` & `niridesk-wallpaperd` IPC forwarding (`stage_bridge.rs`).
//! - `wallpaper.json` mtime-guarded reload (`fs_safe` bounded reads) or disk resolution
//!   (`helpers.rs`).

use niridesk_sys::{WallpaperKind, scan_wallpaper_library};

use crate::state::UiEvent;

use super::{WallpaperEnv, WallpaperWorker};

impl WallpaperWorker {
    /// Apply persisted wallpaper selection once the initial background library scan completes.
    pub(in crate::backend) async fn on_boot_scan_ready(&mut self, env: &WallpaperEnv<'_>) {
        self.boot_done = true;
        let Some(sel) = self
            .controller
            .state()
            .effective_selection_for_output(env.primary_output.as_deref())
            .cloned()
        else {
            self.boot_retry_left = 0;
            return;
        };
        if sel.path.is_empty() {
            self.boot_retry_left = 0;
            return;
        }

        let (item_opt, assets_dir) = self.resolve_item_and_assets(&sel.path).await;
        if let Some(item) = item_opt {
            let eff_disp = self.controller.state().effective_display_for_output(
                Some(&item.canonical_key),
                env.primary_output.as_deref(),
            );
            if !self.ephemeral {
                match self
                    .apply_checked(
                        &item,
                        env.global_target(item.kind),
                        env.primary_dims,
                        assets_dir.as_deref(),
                    )
                    .await
                {
                    Ok(act) => {
                        let _ = self.ui_tx.send(UiEvent::WallpaperDisplayUpdated(eff_disp));
                        self.boot_retry_left = 0;
                        act.publish(&self.ui_tx);
                        if item.kind != WallpaperKind::Image {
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
                    }
                    Err(
                        niridesk_sys::WallpaperError::RendererBusy
                        | niridesk_sys::WallpaperError::RendererRejected
                        | niridesk_sys::WallpaperError::RendererUnconfirmed,
                    ) => {
                        // A late mount can be retried. A failed or unconfirmed
                        // renderer handoff must never be replayed at startup.
                        self.boot_retry_left = 0;
                    }
                    Err(_) if item.kind == WallpaperKind::Image => {
                        // A corrupt saved path must not be queued again as
                        // an unchecked GTK fallback after preparation failed.
                        self.boot_retry_left = 0;
                    }
                    Err(_) => {}
                }
            } else {
                self.boot_retry_left = 0;
                let _ = self.ui_tx.send(UiEvent::WallpaperDisplayUpdated(eff_disp));
                let _ = self.ui_tx.send(UiEvent::WallpaperBackdropUpdated {
                    image_path: Some(item.media_path),
                    external_active: false,
                    fallback_notice: None,
                });
            }
        }
    }

    /// 1Hz health check: retries late-mounted volumes at boot, reaps exited renderers, applies
    /// live auto-fit once mpv reports decoded dimensions, and advances finished finite videos.
    pub(in crate::backend) async fn on_health_tick(&mut self, env: &WallpaperEnv<'_>) {
        // Retry late-mounted volumes (e.g. `/mnt/games`) right after reboot if live selection failed initial scan.
        if self.boot_done && self.boot_retry_left > 0 && !self.controller.has_external_renderer() {
            self.retry_boot_live_selection(env).await;
        }

        let mut advance_on_video_finish = false;
        if let Some((fallback, clean_video_eof)) =
            self.controller.poll_external_renderer_exited_with_status()
        {
            if clean_video_eof && self.controller.state().playlist.is_finite_playback() {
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
            self.advance_playlist_once(env).await;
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

    async fn retry_boot_live_selection(&mut self, env: &WallpaperEnv<'_>) {
        self.boot_retry_left = self.boot_retry_left.saturating_sub(1);
        let Some(sel) = self
            .controller
            .state()
            .effective_selection_for_output(env.primary_output.as_deref())
            .cloned()
            .filter(|s| s.mode == "live" && !s.path.is_empty())
        else {
            self.boot_retry_left = 0;
            return;
        };

        let retry_state = self.controller.state().clone();
        if let Ok(scanned) =
            tokio::task::spawn_blocking(move || scan_wallpaper_library(&retry_state, &[])).await
        {
            *self.library.write().await = scanned;
        }
        let (item_opt, assets_dir) = self.resolve_item_and_assets(&sel.path).await;
        if let Some(item) = item_opt {
            let eff_disp = self.controller.state().effective_display_for_output(
                Some(&item.canonical_key),
                env.primary_output.as_deref(),
            );
            match self
                .apply_checked(
                    &item,
                    env.global_target(item.kind),
                    env.primary_dims,
                    assets_dir.as_deref(),
                )
                .await
            {
                Ok(act) => {
                    self.boot_retry_left = 0;
                    let _ = self.ui_tx.send(UiEvent::WallpaperDisplayUpdated(eff_disp));
                    act.publish(&self.ui_tx);
                }
                Err(
                    niridesk_sys::WallpaperError::RendererBusy
                    | niridesk_sys::WallpaperError::RendererRejected
                    | niridesk_sys::WallpaperError::RendererUnconfirmed,
                ) => self.boot_retry_left = 0,
                Err(_) => {}
            }
        }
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
