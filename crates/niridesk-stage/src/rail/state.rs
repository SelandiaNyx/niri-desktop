//! Stateful controller coordinating `StageRailState`, springs, HiDPI icon cache, and Idle 0 FPS.
//!
//! # Responsibilities
//! - Owns the live sanitized [`StageRailState`], workspace highlight slide [`AnalyticalSpring`],
//!   [`TrayIconCache`], and [`RailInputState`].
//! - Computes the strict **Idle 0 FPS** predicate (`needs_frame(audio_active, reduced_motion)`):
//!   returns `false` when no state change, no hover/input change, no unsettled spring, and no
//!   active audio FFT pulse is running — guaranteeing zero GPU/CPU spin when stationary.
//! - Detects missing HiDPI tray icons on `apply_state` or output scale changes so `wayland_host.rs`
//!   emits `StageEvent::NeedTrayIcon` strictly on cache miss.

use niridesk_design::ResolvedTheme;
use niridesk_protocol::stage::StageRailState;

use super::icon_cache::{PendingIconRequest, TrayIconCache};
use super::input::RailInputState;
use super::layout::{RailSceneLayout, build_rail_scene_layout};
use crate::cli::StageEdge;
use crate::physics::{AnalyticalSpring, SpringParams};

/// High-level state controller for `niridesk-stage --role full`'s optical rail.
pub struct StageRailController {
    state: StageRailState,
    ws_slide_spring: AnalyticalSpring,
    active_ws_idx: u8,
    pub icons: TrayIconCache,
    pub input: RailInputState,
    dirty: bool,
    last_scene: Option<RailSceneLayout>,
}

impl StageRailController {
    pub fn new(edge: StageEdge, scale_120: u32) -> Self {
        let state = StageRailState {
            dock_edge: edge.as_str().to_string(),
            ..StageRailState::default()
        };
        Self {
            state,
            ws_slide_spring: AnalyticalSpring::new(0.0, SpringParams::SPATIAL_GLASS),
            active_ws_idx: 1,
            icons: TrayIconCache::new(scale_120),
            input: RailInputState::new(),
            dirty: true,
            last_scene: None,
        }
    }

    pub fn state(&self) -> &StageRailState {
        &self.state
    }

    pub fn rail_visible(&self) -> bool {
        self.state.rail_visible
    }

    pub fn rail_style(&self) -> &str {
        &self.state.rail_style
    }

    pub fn last_scene(&self) -> Option<&RailSceneLayout> {
        self.last_scene.as_ref()
    }

    /// A scene and its hover coordinates refer to a particular wl_surface.
    /// Invalidate them before accepting pointer input after an output change.
    pub(crate) fn reset_view(&mut self) {
        self.last_scene = None;
        self.input = RailInputState::new();
        self.mark_dirty();
    }

    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    /// Apply a newly received `StageRequest::SyncRailState`, returning `(edge_or_style_changed,
    /// missing_tray_icons)` so caller updates layer anchor/regions and emits `NeedTrayIcon` ONLY
    /// on cache misses.
    pub fn apply_state(
        &mut self,
        incoming: StageRailState,
        reduced_motion: bool,
    ) -> (bool, Vec<PendingIconRequest>) {
        let clean = incoming.sanitized();
        if clean == self.state {
            // Identical state: strictly preserve Idle 0 FPS!
            let missing = self.icons.collect_missing_all(&self.state);
            return (false, missing);
        }

        let geom_changed = clean.dock_edge != self.state.dock_edge
            || clean.rail_style != self.state.rail_style
            || clean.rail_visible != self.state.rail_visible
            || clean.show_telemetry != self.state.show_telemetry
            || clean.show_workspaces != self.state.show_workspaces
            || clean.show_running_apps != self.state.show_running_apps
            || clean.show_media_capsule != self.state.show_media_capsule
            || clean.show_activity_dots != self.state.show_activity_dots
            || clean.show_tray != self.state.show_tray
            || clean.show_wireless_battery != self.state.show_wireless_battery
            || clean.show_perf_button != self.state.show_perf_button
            || clean.show_ai_button != self.state.show_ai_button
            || clean.end_controls_order != self.state.end_controls_order
            || clean.custom_capsules.len() != self.state.custom_capsules.len();

        let next_active_ws = clean
            .workspaces
            .iter()
            .find(|w| w.active)
            .map_or(self.active_ws_idx, |w| w.idx);
        if next_active_ws != self.active_ws_idx {
            let dir = if next_active_ws > self.active_ws_idx {
                -1.0_f32
            } else {
                1.0_f32
            };
            self.active_ws_idx = next_active_ws;
            if reduced_motion {
                self.ws_slide_spring.snap_to(0.0);
            } else {
                // Impulse from previous direction decaying analytically back to 0.0.
                self.ws_slide_spring.snap_to(dir);
                self.ws_slide_spring.set_target(0.0);
            }
        }

        self.state = clean;
        self.dirty = true;
        let missing = self.icons.collect_missing_all(&self.state);
        (geom_changed, missing)
    }

    /// Update output fractional DPI scale; re-requests visible icons if physical target size changed.
    pub fn set_scale_120(&mut self, scale_120: u32) -> Vec<PendingIconRequest> {
        if self.icons.set_scale_120(scale_120) {
            self.dirty = true;
            return self.icons.collect_missing_all(&self.state);
        }
        Vec::new()
    }

    /// Advance springs by `dt_secs` and return whether another animation frame is needed.
    pub fn step_animations(&mut self, dt_secs: f32, reduced_motion: bool) -> bool {
        if !self.ws_slide_spring.is_settled() {
            let _ = self.ws_slide_spring.step(dt_secs, reduced_motion);
            self.dirty = true;
        }
        !self.ws_slide_spring.is_settled()
    }

    /// Strict **Idle 0 FPS** predicate: returns `true` ONLY when state/input mutated, springs are
    /// settling, or live non-silent PipeWire audio FFT is animating (and not `reduced_motion`).
    pub fn needs_frame(
        &self,
        extra_animating: bool,
        audio_active: bool,
        reduced_motion: bool,
    ) -> bool {
        if !self.state.rail_visible {
            return self.dirty;
        }
        self.dirty
            || extra_animating
            || !self.ws_slide_spring.is_settled()
            || (audio_active && !reduced_motion)
    }

    /// Rebuild and cache the current logical scene layout and consume the dirty flag.
    pub fn rebuild_scene(
        &mut self,
        theme: &ResolvedTheme,
        edge: StageEdge,
        output_logical_w: i32,
        output_logical_h: i32,
        margin_px: i32,
        shadow_pad_px: i32,
    ) -> &RailSceneLayout {
        let scene = self.scene_for(
            theme,
            edge,
            (output_logical_w, output_logical_h),
            margin_px,
            shadow_pad_px,
            true,
        );
        self.mark_presented();
        self.last_scene.insert(scene)
    }

    /// Layout in this output's logical coordinate space. The caller owns the
    /// snapshot and installs it for input only after EGL accepts the frame.
    /// Only the output under the pointer receives a hover highlight.
    pub(crate) fn scene_for(
        &self,
        theme: &ResolvedTheme,
        edge: StageEdge,
        logical_size: (i32, i32),
        margin_px: i32,
        shadow_pad_px: i32,
        hovered: bool,
    ) -> RailSceneLayout {
        build_rail_scene_layout(
            &self.state,
            theme,
            edge,
            logical_size.0,
            logical_size.1,
            margin_px,
            shadow_pad_px,
            if hovered {
                self.input.hovered.as_ref()
            } else {
                None
            },
            self.ws_slide_spring.position(),
        )
    }

    pub(crate) fn mark_presented(&mut self) {
        self.dirty = false;
    }
}

#[cfg(test)]
mod tests {
    use niridesk_design::{ColorMode, EyeCareMode, default_preset};

    use super::*;

    #[test]
    fn idle_0_fps_predicate_goes_false_once_settled_and_silent() {
        let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
        let mut ctrl = StageRailController::new(StageEdge::Left, 150);
        assert!(ctrl.needs_frame(false, false, false));

        // Initial render clears dirty flag -> strictly Idle 0 FPS!
        let _ = ctrl.rebuild_scene(&theme, StageEdge::Left, 1920, 1080, 4, 16);
        assert!(!ctrl.needs_frame(false, false, false));

        // Pushing identical state MUST NOT wake a redraw!
        let same = ctrl.state().clone();
        let (geom_changed, missing) = ctrl.apply_state(same, false);
        assert!(!geom_changed);
        assert!(missing.is_empty());
        assert!(!ctrl.needs_frame(false, false, false));

        // Active audio FFT wakes rendering unless reduced_motion is enabled.
        assert!(ctrl.needs_frame(false, true, false));
        assert!(!ctrl.needs_frame(false, true, true));
    }
}
