//! Interactive wallpaper requests. One result goes to the GTK request
//! generation and its matching optional RPC. Disk reads, live playlists and
//! renderers stay on the worker. Expired queued calls cannot start playback.
//! The timer and playback event handlers live in playlist_and_sync.

use niridesk_ipc::WallpaperResult;
use tokio::sync::oneshot;

use super::{WallpaperEnv, WallpaperWorker, helpers::reload_preferences};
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
        } else if !reload_preferences(&mut self.controller).await {
            WallpaperResult::Preferences
        } else if expired() {
            WallpaperResult::Unconfirmed
        } else {
            // Once submission starts, complete the handoff even if a caller
            // disappears. Retrying could advance the playlist twice.
            self.submit_choice(choice, env).await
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
                // A freshly edited playlist takes precedence over the local
                // image list captured when GTK started, including videos.
                if !self.controller.state().playlist.items.is_empty() || catalog.is_none() {
                    let result = self.advance_playlist_once(env).await;
                    if result != WallpaperResult::Empty {
                        return result;
                    }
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
        if !reload_preferences(&mut self.controller).await {
            return WallpaperResult::Preferences;
        }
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
