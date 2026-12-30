//! Interactive wallpaper requests. One result goes to the GTK request
//! generation and its matching optional RPC. Disk reads, live playlists and
//! renderers stay on the worker. Expired queued calls cannot start playback.
//! The timer and playback event handlers live in playlist_and_sync.

use niridesk_ipc::WallpaperResult;
use tokio::sync::oneshot;

use super::{WallpaperEnv, WallpaperWorker};
use crate::state::{UiEvent, WallpaperChoice};

impl WallpaperWorker {
    pub(in crate::backend) async fn select(
        &mut self,
        choice: WallpaperChoice,
        request: u64,
        reply: Option<oneshot::Sender<WallpaperResult>>,
        env: &WallpaperEnv<'_>,
    ) {
        if self.ephemeral {
            return;
        }
        let expired = || reply.as_ref().is_some_and(oneshot::Sender::is_closed);
        let result = if expired() {
            WallpaperResult::Unconfirmed
        } else if let Ok(document) = self.controller.read_preferences().await {
            if expired() {
                WallpaperResult::Unconfirmed
            } else {
                self.apply_operation(document, Some(choice), false, env)
                    .await.map_or_else(|reason| reason, |_| WallpaperResult::Accepted)
            }
        } else {
            WallpaperResult::Preferences
        };
        let _ = self
            .ui_tx
            .send(UiEvent::WallpaperRequestFinished { request, result });
        if let Some(tx) = reply {
            let _ = tx.send(result);
        }
    }

    pub(super) async fn submit_choice(
        &mut self,
        choice: WallpaperChoice,
        env: &WallpaperEnv<'_>,
    ) -> WallpaperResult {
        let path = match choice {
            WallpaperChoice::Path(path) => path,
            WallpaperChoice::Next { catalog } => {
                // A cached fallback from the launcher must not bypass the
                // same suppression as timer and end-of-playback events.
                if self.controller.suppress_rotation() {
                    return WallpaperResult::Independent;
                }
                // A freshly edited playlist takes precedence over the local
                // image list captured when GTK started, including videos.
                if !self.controller.state().playlist.items.is_empty() || catalog.is_none() {
                    // Empty means there is no eligible choice in that
                    // queue. An unrelated directory is not a substitute.
                    return self.advance_playlist_once(env).await;
                }
                let Some(path) = catalog else {
                    return WallpaperResult::Empty;
                };
                path
            }
        };
        let (item, assets_dir) = self.resolve_item_and_assets(&path).await;
        match item {
            Some(item) => {
                self.apply_item_and_sync(&item, assets_dir.as_deref(), env, true)
                    .await
            }
            None => WallpaperResult::Failed,
        }
    }

    pub(in crate::backend) async fn reload_display(
        &mut self,
        env: &WallpaperEnv<'_>,
    ) -> WallpaperResult {
        if self.ephemeral {
            return WallpaperResult::Unconfirmed;
        }
        let Ok(document) = self.controller.read_preferences().await else {
            return WallpaperResult::Preferences;
        };
        let requested = niridesk_sys::wallpaper_engine::RuntimeLayout::requested(&document);
        if requested
            && !self.controller.has_output_layout()
            && self.controller.suppress_rotation()
            && (self.presented.is_some() || self.controller.has_external_renderer())
        {
            // A manual global selection keeps the user's saved pins.
            // A legacy slider refresh must not reactivate them. A fresh
            // explicit Layout request can still restore those assignments.
            self.controller.retain_restrictions(&document);
            return WallpaperResult::Independent;
        }
        if self.controller.has_output_layout() || requested {
            // Legacy display refreshes can be repeated by slider events.
            // A live owner receipt for the exact installed document and
            // outputs is sufficient. An explicit reviewed retry bypasses
            // this optimization to permit intentional same-path reloads.
            let mut outputs = env.connected.clone();
            outputs.sort_unstable();
            if self.layout_revision == Some(document.revision())
                && let Ok(Some(layout)) = self.controller.current_output_layout().await
                && !layout.needs_reapply && layout.blank.is_empty()
                && super::review::matches_outputs(&outputs, &layout.outputs.iter()
                    .map(|output|output.name.clone()).collect::<Vec<_>>())
                && super::review::current(&document).await
            {
                return WallpaperResult::DisplayAccepted;
            }
            let intent = niridesk_ipc::protocol::WallpaperIntent::Layout { outputs };
            return self.apply_review(document, intent, env).await
                .map_or_else(|error| error, |_| WallpaperResult::DisplayAccepted);
        }
        // An old display-only request cannot switch media or apply the
        // candidate's weaker limits to a different, still playing video.
        if self.presented.as_ref() != document.values().selection.as_ref()
            || (self.presented.is_none() && self.controller.has_external_renderer())
        {
            self.controller.retain_restrictions(&document);
            return WallpaperResult::Preferences;
        }
        self.apply_operation(document, None, true, env).await
            .map_or_else(|reason| reason, |_| WallpaperResult::DisplayAccepted)
    }

    pub(super) async fn push_display(&mut self, env: &WallpaperEnv<'_>) -> WallpaperResult {
        let sel_key = self
            .controller
            .state()
            .effective_selection_for_output(env.primary_output.as_deref())
            .map(|s| s.path.clone());
        let eff_disp = self
            .controller
            .state()
            .effective_display_for_output(sel_key.as_deref(), env.primary_output.as_deref());
        let external = self.controller.has_external_renderer();
        let sent = self
            .ui_tx
            .send(UiEvent::WallpaperDisplayUpdated(eff_disp))
            .is_ok();
        let applied = self.controller.apply_display_live(env.primary_dims).await;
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
        // The GTK path only accepts a preference update. With external
        // media, an absent reply cannot be promoted to live confirmation.
        if sent && (!external || applied) {
            WallpaperResult::DisplayAccepted
        } else {
            WallpaperResult::Unconfirmed
        }
    }
}
