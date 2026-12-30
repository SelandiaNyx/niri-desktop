//! `ShellCoordinator` synchronization hooks between `niridesk-shell` and
//! `niridesk-stage --role full` (OSD/tooltip delegation, output policy, Idle 0 FPS rail state
//! diffing, lifecycle handoff with GTK4 fallback, and on-demand tray icon raster uploads).
//!
//! # Responsibilities
//! - Gate `Micro-OSD` and `Rail Tooltip` delegation behind `ephemeral`, `stage_rail_active`, and
//!   `NIRIDESK_DISABLE_STAGE_*` fallbacks.
//! - Push `StageRailState` only when state actually changes (preserving strict Idle 0 FPS).
//! - Coordinate zero-gap handoff into Stage and seamless fallback to GTK4's 5-island rail.
//! - Fulfill `StageEvent::NeedTrayIcon` cache misses with Base64-encoded RGBA8 payloads.
//!
//! # Safety & Invariants
//! - Ephemeral preview/test instances never transmit Stage IPC commands.
//! - Theme, rail edge, output policy, and initial rail state are pushed before suspending GTK4
//!   islands to prevent visual gaps during activation.

use niridesk_ipc::stage::{StageRailOutputPolicy, StageRequest, encode_rgba_base64};
use niridesk_ipc::{OsdPayload, UiLocale};

use super::super::super::ShellCoordinator;
use super::super::icon_raster::{
    resolve_app_icon_rgba8, resolve_sni_tray_icon_rgba8, resolve_ui_slot_icon_rgba8,
};
use super::super::state_projection::{build_stage_rail_state, build_stage_set_theme_request};
use crate::state::BackendCommand;

/// Pure delegation gate shared by `Micro-OSD` and `Rail Tooltip`.
pub(super) const fn stage_overlay_delegated(
    ephemeral: bool,
    stage_rail_active: bool,
    disabled_by_env: bool,
) -> bool {
    !ephemeral && stage_rail_active && !disabled_by_env
}

impl ShellCoordinator {
    /// `true` when `Micro-OSD` should render on `niridesk-stage`'s single EGL context.
    pub(crate) fn stage_osd_delegated(&self) -> bool {
        stage_overlay_delegated(
            self.model.ephemeral,
            self.stage_rail_active,
            self.stage_osd_disabled,
        )
    }

    /// `true` when `Rail Tooltip` should render on `niridesk-stage`'s single EGL context.
    pub(crate) fn stage_tooltip_delegated(&self) -> bool {
        stage_overlay_delegated(
            self.model.ephemeral,
            self.stage_rail_active,
            self.stage_tooltip_disabled,
        )
    }

    /// Display a `Micro-OSD` payload via `niridesk-stage-osd` when active (or GTK4 fallback).
    pub(crate) fn present_osd(&self, payload: &OsdPayload) {
        if self.stage_osd_delegated() {
            if self.osd.is_active() {
                self.osd.hide_immediately();
            }
            let mon_h = crate::surfaces::resolve_monitor_height_px();
            let state = crate::surfaces::osd::project_osd_payload_to_stage(
                payload,
                self.model.locale(),
                mon_h,
                1400,
            );
            self.backend
                .send(BackendCommand::StageRequest(Box::new(StageRequest::ShowOsd {
                    state: Box::new(state),
                })));
        } else {
            self.osd.sync_rail_clearance(
                self.model.snapshot.rail_edge,
                self.model.snapshot.rail_visible,
                self.active_rail_exclusive_zone_px(),
            );
            self.osd.show_payload(payload);
        }
    }

    /// Display a Desktop Mode OSD pill via `niridesk-stage-osd` when active (or GTK4 fallback).
    pub(crate) fn present_desktop_mode_osd(&self, mode_key: &str, locale: UiLocale) {
        if self.stage_osd_delegated() {
            if self.osd.is_active() {
                self.osd.hide_immediately();
            }
            let mon_h = crate::surfaces::resolve_monitor_height_px();
            let state = crate::surfaces::osd::project_desktop_mode_to_stage_osd(
                mode_key, locale, mon_h, 1400,
            );
            self.backend
                .send(BackendCommand::StageRequest(Box::new(StageRequest::ShowOsd {
                    state: Box::new(state),
                })));
        } else {
            self.osd.sync_rail_clearance(
                self.model.snapshot.rail_edge,
                self.model.snapshot.rail_visible,
                self.active_rail_exclusive_zone_px(),
            );
            self.osd.show_desktop_mode(mode_key, locale);
        }
    }

    /// Sync current Niri primary/focused output hints to `niridesk-stage`'s `OutputManager`.
    pub(crate) fn sync_stage_output_policy(&self) {
        if self.model.ephemeral || !self.stage_rail_active {
            return;
        }
        let focused = self
            .model
            .niri
            .focused_workspace()
            .and_then(|w| w.output.clone());
        self.backend
            .send(BackendCommand::StageRequest(Box::new(
                StageRequest::SetOutputPolicy {
                    policy: StageRailOutputPolicy::Primary,
                    // Niri's focused workspace is not a primary-output
                    // declaration. The default uses Stage's stable registry
                    // selection until an explicit connector is selected.
                    primary_output: None,
                    focused_output: focused,
                },
            )));
    }

    /// Push `StageRailState` to `niridesk-stage --role full` ONLY when active AND state actually
    /// mutated since the previous sync (enforcing strict Idle 0 FPS on the Stage side).
    pub(crate) fn sync_stage_rail_if_changed(&mut self) {
        if self.model.ephemeral || !self.stage_rail_active {
            return;
        }
        let next = build_stage_rail_state(&self.model);
        if self.last_stage_rail_state.as_ref() == Some(&next) {
            return;
        }
        self.last_stage_rail_state = Some(next.clone());
        self.backend
            .send(BackendCommand::StageSyncRailState(Box::new(next)));
    }

    /// Handle `StageRailStateChanged { active }` handoff between `niridesk-stage --role full`
    /// and GTK4's 5-island `SpatialRailSurface`.
    pub(crate) fn handle_stage_rail_lifecycle(&mut self, active: bool) {
        if self.model.ephemeral {
            return;
        }
        self.stage_rail_active = active;
        self.rail_tooltip
            .set_stage_delegated(self.stage_tooltip_delegated());
        if active {
            // Push theme, edge, and initial metadata-only rail state BEFORE suspending GTK4 islands
            // so Stage renders its first optical rail frame with zero visual gap.
            self.last_stage_rail_state = None;
            let theme_req = build_stage_set_theme_request(&self.model);
            self.backend
                .send(BackendCommand::StageSyncTheme(Box::new(theme_req)));
            self.backend.send(BackendCommand::StageSyncTheme(Box::new(
                StageRequest::SetRailEdge {
                    edge: self.model.snapshot.rail_edge.as_slug().to_string(),
                },
            )));
            self.sync_stage_output_policy();
            self.sync_stage_rail_if_changed();
            self.rail.set_stage_suspended(true);
            self.sync_compositor_blur_all();
        } else {
            // Automatic seamless fallback to GTK4 5-island Spatial Rail if Stage exits/crashes.
            self.last_stage_rail_state = None;
            self.rail.set_stage_suspended(false);
            self.rail.sync_from_model(&self.model);
            self.rail.sync_dynamic_offsets();
            self.sync_compositor_blur_all();
        }
    }

    /// Fulfill `StageEvent::NeedTrayIcon { item_id, icon_hash, target_px }` strictly on Stage cache
    /// miss or HiDPI output scale change, supporting themed UI symbolic/brand icons (`"ui:<slot>"`),
    /// real `.desktop` running-app icons (`"app:<app_id>"`), and SNI tray icons.
    pub(crate) fn handle_stage_need_tray_icon(
        &mut self,
        item_id: &str,
        icon_hash: u64,
        target_px: u16,
    ) {
        if self.model.ephemeral || !self.stage_rail_active {
            return;
        }
        let resolved = if let Some(slot) = item_id.strip_prefix("ui:") {
            resolve_ui_slot_icon_rgba8(&self.model, slot, target_px)
        } else if let Some(app_key) = item_id.strip_prefix("app:") {
            resolve_app_icon_rgba8(&self.model, app_key, target_px)
        } else {
            self.model
                .tray_items
                .iter()
                .find(|it| it.registered_id == item_id)
                .and_then(|item| resolve_sni_tray_icon_rgba8(item, target_px))
        };
        let Some((w, h, rgba)) = resolved else {
            return;
        };
        let rgba_b64 = encode_rgba_base64(&rgba);
        self.backend.send(BackendCommand::StageUploadTrayIcon {
            icon_hash,
            width: w,
            height: h,
            rgba_b64,
        });
    }
}
