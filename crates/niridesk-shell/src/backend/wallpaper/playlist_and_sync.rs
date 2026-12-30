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
            self.advance_finished(env).await;
        }
    }

    /// Only the acknowledged selection may authorize its next automatic
    /// step. A failed boot, an uncertain handoff or an unsaved selection
    /// must not be mistaken for a new program merely because a timer fired.
    async fn rotation_ready(&mut self, env: &WallpaperEnv<'_>, timer_tick_ms: Option<u64>) -> bool {
        if self.ephemeral
            || !self.boot_done
            || self.topology.pending_boot
            || (self.presented.is_none() && self.controller.has_external_renderer())
            || self
                .controller
                .reviewed()
                .is_none_or(|doc| self.presented.as_ref() != doc.values().selection.as_ref())
        {
            return false;
        }
        self.prepare_policy(env);
        self.controller.confirm_rotation(timer_tick_ms).await
    }

    /// Both the subscriber and health polling can observe completion. Use
    /// exactly the same authorization for either notification path.
    pub(super) async fn advance_finished(&mut self, env: &WallpaperEnv<'_>) {
        if self.rotation_ready(env, None).await {
            self.advance_playlist_once(env).await;
        }
    }

    /// Rotate only the accepted playlist, subject to any new limits.
    pub(in crate::backend) async fn on_playlist_tick(&mut self, env: &WallpaperEnv<'_>) {
        sync_wp_controller_prefs_from_disk_if_changed(
            &mut self.controller,
            &mut self.last_wp_mtime,
        )
        .await;
        let now_ms = current_unix_ms();
        if !self.rotation_ready(env, Some(now_ms)).await {
            return;
        }

        let next = {
            let lib = self.library.read().await;
            self.controller
                .poll_playlist_due(now_ms, &lib.items, &WallpaperLibraryFilter::default())
                .cloned()
        };
        if let Some(item) = next {
            self.apply_playlist_item(&item, env, false).await;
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
        self.topology_changed();
        if dims_changed
            && self.controller.has_external_renderer()
            && !self.controller.has_output_layout()
        {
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
        sync_wp_controller_prefs_from_disk_if_changed(
            &mut self.controller,
            &mut self.last_wp_mtime,
        )
        .await;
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
        sync_wp_controller_prefs_from_disk_if_changed(
            &mut self.controller,
            &mut self.last_wp_mtime,
        )
        .await;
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
        let next = {
            let lib = self.library.read().await;
            self.controller
                .select_next_wallpaper(&lib.items, &WallpaperLibraryFilter::default())
                .cloned()
        };
        let Some(item) = next else {
            return Selection::Empty;
        };
        self.apply_playlist_item(&item, env, true).await
    }

    /// The catalog may outlive an entire mount or a changed project.json.
    /// Reuse the bounded explicit-choice resolver and recheck the rating.
    /// A directory entry must still name the same media and preview.
    async fn apply_playlist_item(
        &mut self,
        cached: &WallpaperItem,
        env: &WallpaperEnv<'_>,
        record_step: bool,
    ) -> Selection {
        let (resolved, assets) = self.resolve_item_and_assets(&cached.canonical_key).await;
        let Some(item) = resolved else {
            return Selection::Failed;
        };
        if item.canonical_key != cached.canonical_key
            || item.kind != cached.kind
            || item.media_path.as_os_str() != cached.media_path.as_os_str()
            || item.preview_path != cached.preview_path
            || item.source != cached.source
            || item.workshop_id != cached.workshop_id
            || item.content_rating != cached.content_rating
            || !WallpaperLibraryFilter::default()
                .matches(&item, &self.controller.state().rating_filter)
        {
            return Selection::Failed;
        }
        self.apply_item_and_sync(&item, assets.as_deref(), env, record_step)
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
        // File resolution may have yielded to an editor. Do not start a
        // renderer on a stale candidate. The post-presentation write still
        // checks this exact revision independently.
        let Some(document) = self.controller.reviewed() else {
            return Selection::Preferences;
        };
        if !super::review::current(document).await {
            return Selection::Preferences;
        }
        self.prepare_policy(env);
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
            self.remember_presentation();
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
            // Presentation happened even if another editor changed the
            // file during decode. Do not claim the change was persisted.
            return match self.controller.persist_selection().await {
                Ok(_) => Selection::Accepted,
                Err(_) => Selection::Unsaved,
            };
        }
        Selection::Failed
    }
}

#[cfg(test)]
mod tests;
