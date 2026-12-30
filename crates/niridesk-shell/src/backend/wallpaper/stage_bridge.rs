//! `niridesk-stage` & `niridesk-wallpaperd` IPC bridge methods on [`WallpaperWorker`].
//!
//! ## What This Module Owns
//! - Forwarding `ColorFieldUpdated`, `RailAction`, and `NeedTrayIcon` events to the GTK main loop.
//! - Sending `SetWindowAdjacent`, `SetTheme`, `SyncRailState`, `UploadTrayIcon`, and overlay
//!   requests to `niridesk-stage --role full`, plus launching/attaching the Stage rail worker.
//!
//! ## What This Module Does NOT Own
//! - Playlist rotation, late-mount retries, or library scanning (`mod.rs`).
//! - Disk wallpaper resolution or `wallpaper.json` mtime reloading (`helpers.rs`).

use niridesk_sys::WallpaperStateFile;

use crate::state::UiEvent;

use super::WallpaperWorker;

// Until Niri publishes the output map, an override for any connector can
// be the actual user selection. Even an unavailable volume or a missing
// fallback is an intent to load media, not a default-background request.
fn unselected(state: &WallpaperStateFile) -> bool {
    state
        .selection
        .iter()
        .chain(
            state
                .outputs
                .values()
                .filter_map(|output| output.selection.as_ref()),
        )
        .all(|choice| {
            choice.path.is_empty() && choice.fallback.as_deref().is_none_or(str::is_empty)
        })
}

impl WallpaperWorker {
    /// Forward `niridesk-wallpaperd` first-frame / static `ColorFieldUpdated` event to the GTK loop.
    pub(in crate::backend) fn on_color_field_notified(&self) {
        if let Some(niridesk_sys::WallpaperdEvent::ColorFieldUpdated {
            path,
            seeds_hex,
            edge_luma_p95_permille,
            mean_luma_permille,
            scene_cut,
            ..
        }) = self.controller.take_latest_color_field()
            && !seeds_hex.is_empty()
        {
            let _ = self.ui_tx.send(UiEvent::WallpaperColorFieldReady {
                generation: None,
                path,
                seeds_hex,
                edge_luma_p95_permille: Some(edge_luma_p95_permille),
                mean_luma_permille: Some(mean_luma_permille),
                scene_cut,
            });
        }
    }

    /// Forward `niridesk-stage` `ColorFieldUpdated` event to the GTK loop's `ColorFieldDamper`.
    pub(in crate::backend) fn on_stage_color_field_notified(&self) {
        if let Some(niridesk_sys::StageEvent::ColorFieldUpdated {
            path,
            seeds_hex,
            edge_luma_p95_permille,
            mean_luma_permille,
            scene_cut,
        }) = self.controller.take_latest_stage_color_field()
            && !seeds_hex.is_empty()
        {
            // Reorder `[top, right, bottom, left]` (Stage UBO) -> `[top, bottom, left, right]` (Shell).
            let reordered = [
                edge_luma_p95_permille[0],
                edge_luma_p95_permille[2],
                edge_luma_p95_permille[3],
                edge_luma_p95_permille[1],
            ];
            let _ = self.ui_tx.send(UiEvent::WallpaperColorFieldReady {
                generation: None,
                path,
                seeds_hex,
                edge_luma_p95_permille: Some(reordered),
                mean_luma_permille: Some(mean_luma_permille),
                scene_cut,
            });
        }
    }

    pub(in crate::backend) async fn sync_stage_window_adjacent(&mut self, adjacent: bool) {
        if self.ephemeral {
            return;
        }
        self.controller.set_stage_window_adjacent(adjacent).await;
    }

    pub(in crate::backend) async fn sync_stage_theme(
        &mut self,
        req: &niridesk_ipc::stage::StageRequest,
    ) {
        if self.ephemeral {
            return;
        }
        self.controller.set_stage_theme(req).await;
    }

    pub(in crate::backend) fn rail_placement_probe(
        &self,
        placement: &niridesk_sys::RailPlacement,
        focus: Option<&str>,
    ) -> Option<niridesk_sys::wallpaper_engine::stage_client::RailPlacementProbe> {
        if self.ephemeral {
            return None;
        }
        self.controller.rail_placement_probe(placement, focus)
    }

    pub(in crate::backend) async fn send_stage_request(
        &self,
        req: &niridesk_ipc::stage::StageRequest,
    ) {
        if self.ephemeral {
            return;
        }
        if let Err(err) = self.controller.send_stage_request(req).await {
            tracing::debug!(
                ?err,
                "failed to send overlay/policy request to niridesk-stage"
            );
        }
    }

    /// Launch (or attach to) `niridesk-stage --role full` at boot in non-ephemeral sessions so
    /// Stage takes over the optical Spatial Rail and `niridesk-shell` can unrealize its 5 GTK4
    /// rail islands. Failures degrade cleanly to GTK4's built-in `SpatialRailSurface`.
    pub(in crate::backend) async fn start_stage_rail_if_enabled(&mut self, edge: &str) {
        if self.ephemeral || !self.controller.is_stage_enabled() {
            return;
        }
        match self.controller.ensure_stage_rail_started(edge).await {
            Ok(pid) => {
                tracing::info!(
                    pid,
                    edge,
                    "niridesk-stage --role full attached for optical rail"
                );
                let _ = self
                    .ui_tx
                    .send(UiEvent::StageRailStateChanged { active: true });
                // The regular static and video handoffs use their own load
                // acknowledgments. A fresh installation never sends either.
                // Stage answers Ping only after its first background swap.
                if self.controller.is_stage_rail_active()
                    && !self.controller.has_external_renderer()
                    && unselected(self.controller.state())
                    && self.controller.stage_has_default_backdrop(pid).await
                {
                    let _ = self.ui_tx.send(UiEvent::StageDefaultBackdropReady);
                }
            }
            Err(err) => {
                tracing::info!(
                    ?err,
                    "niridesk-stage optical rail unavailable; keeping native GTK4 SpatialRailSurface"
                );
            }
        }
    }

    /// Forward buffered `StageEvent::{RailAction, NeedTrayIcon}` events onto the GTK main thread.
    pub(in crate::backend) fn on_stage_rail_events_notified(&self) {
        for ev in self.controller.drain_stage_rail_events() {
            match ev {
                niridesk_sys::StageEvent::RailAction { action } => {
                    let _ = self.ui_tx.send(UiEvent::StageRailAction(action));
                }
                niridesk_sys::StageEvent::NeedTrayIcon {
                    item_id,
                    icon_hash,
                    target_px,
                } => {
                    let _ = self.ui_tx.send(UiEvent::StageNeedTrayIcon {
                        item_id,
                        icon_hash,
                        target_px,
                    });
                }
                _ => {}
            }
        }
    }

    pub(in crate::backend) async fn sync_stage_rail_state(
        &self,
        state: &niridesk_ipc::stage::StageRailState,
    ) {
        if self.ephemeral {
            return;
        }
        if let Err(err) = self.controller.sync_stage_rail_state(state).await {
            tracing::debug!(?err, "failed to push SyncRailState to niridesk-stage");
        }
    }

    pub(in crate::backend) async fn upload_stage_tray_icon(
        &self,
        icon_hash: u64,
        width: u16,
        height: u16,
        rgba_b64: String,
    ) {
        if self.ephemeral {
            return;
        }
        if let Err(err) = self
            .controller
            .upload_stage_tray_icon(icon_hash, width, height, rgba_b64)
            .await
        {
            tracing::debug!(
                ?err,
                icon_hash,
                "failed to upload HiDPI tray icon to niridesk-stage"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_empty_global_and_output_choices_can_use_stage_default() {
        let state = |value| serde_json::from_value::<WallpaperStateFile>(value).unwrap();
        assert!(unselected(&WallpaperStateFile::default()));
        assert!(unselected(&state(serde_json::json!({
            "selection": {"path": ""},
            "outputs": {"sample": {"fit_mode": "cover"}}
        }))));
        for choice in [
            serde_json::json!({"path": "pending.png"}),
            serde_json::json!({"path": "movie", "mode": "live"}),
            serde_json::json!({"fallback": "offline.png"}),
        ] {
            assert!(!unselected(&state(
                serde_json::json!({"selection": choice})
            )));
            assert!(!unselected(&state(serde_json::json!({
                "outputs": {"sample": {"selection": choice}}
            }))));
        }
    }
}
