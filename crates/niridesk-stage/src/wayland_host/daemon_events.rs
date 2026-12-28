//! Per-tick IPC dispatch, Wayland state reaction, pointer input, and animation stepping.
//!
//! # Responsibilities
//! - Drains pending NDJSON IPC requests through [`super::ipc_dispatch::dispatch_ipc_request`].
//! - Handles fractional scale changes, hot-plugged output reconciliation, and background redraw
//!   flags produced by Wayland callbacks.
//! - Translates queued pointer clicks, throttled scroll events, and hover transitions into
//!   `StageEvent::RailAction` broadcasts while advancing adaptive refraction, morph spring,
//!   workspace animation, and passive PipeWire FFT state.
//!
//! # Non-Responsibilities
//! - Does NOT create/destroy EGL contexts or issue GL draw calls / `libc::poll()`.

use std::time::{Duration, Instant};

use niridesk_protocol::stage::{StageEvent, StageRailAction, StageRole};

use crate::rail::{RailHitTarget, rail_cross_thickness_px, rail_edge_margin_px};

use super::daemon_init::DaemonRuntime;
use super::ipc_dispatch::{DaemonIpcCtx, dispatch_ipc_request};

/// Per-iteration animation and audio snapshot passed from event processing to rendering.
pub(super) struct FrameTick {
    pub(super) fft32: [f32; 32],
    pub(super) rail_needs_continuous: bool,
}

/// Clamp frame delta time to `[1/240s, 0.25s]` to keep analytical springs numerically stable.
pub(super) fn clamp_frame_dt(elapsed: Duration) -> f32 {
    elapsed.as_secs_f32().clamp(1.0 / 240.0, 0.25)
}

/// Return `true` when any FFT bin exceeds the visual noise floor (`0.01`).
pub(super) fn is_audio_active(fft32: &[f32; 32]) -> bool {
    fft32.iter().any(|&v| v > 0.01)
}

impl DaemonRuntime {
    /// Drain and dispatch pending IPC requests from all connected clients.
    ///
    /// Returns `Ok(true)` if a client requested daemon shutdown.
    pub(super) fn dispatch_pending_ipc(&mut self) -> Result<bool, String> {
        let requests = self.ipc_server.read_pending_requests();
        for (client_id, req) in requests {
            let mut ctx = DaemonIpcCtx {
                role: self.role,
                bound_render_node: &self.bound_render_node,
                main_device_matches: self.main_device_matches,
                swap_interval: self.swap_interval,
                session: &mut self.session,
                egl: &self.egl,
                bg_surface: &self.bg_surface,
                pipeline: &mut self.pipeline,
                theme: &mut self.theme,
                active_edge: &mut self.active_edge,
                layout: &mut self.layout,
                active_wallpaper: &mut self.active_wallpaper,
                pending_color_field_path: &mut self.pending_color_field_path,
                wallpaper_visible: &mut self.wallpaper_visible,
                rail_hidden_committed: &mut self.rail_hidden_committed,
                window_adjacent: &mut self.window_adjacent,
                adaptive_ctrl: &mut self.adaptive_ctrl,
                fade_settling: &mut self.fade_settling,
                rail_ctrl: &mut self.rail_ctrl,
                text_atlas: &mut self.text_atlas,
                overlay_host: &mut self.overlay_host,
                multi_output: &mut self.multi_output,
                bg_dirty: &mut self.bg_dirty,
                rail_dirty: &mut self.rail_dirty,
                outputs_dirty: &mut self.outputs_dirty,
                shutdown_via_ipc: &mut self.shutdown_via_ipc,
                ipc_server: &mut self.ipc_server,
            };
            dispatch_ipc_request(&mut ctx, client_id, req)?;
            if self.shutdown_via_ipc {
                return Ok(true);
            }
        }
        Ok(self.shutdown_via_ipc)
    }

    /// Process Wayland events, pointer input, overlay expiry, and analytical animations.
    pub(super) fn process_events_and_animations(&mut self) -> FrameTick {
        let now = Instant::now();
        let _ = self.overlay_host.expire_if_due(now);
        let elapsed = now.duration_since(self.last_tick);
        self.last_tick = now;
        let dt = clamp_frame_dt(elapsed);

        self.handle_scale_changed();
        self.handle_outputs_changed();
        self.handle_bg_needs_redraw();
        self.handle_pointer_actions(now);
        self.step_adaptive_fade(dt);

        let fft32 = self
            .fft_monitor
            .as_mut()
            .map_or([0.0_f32; 32], |mon| mon.poll_fft32(elapsed));
        let audio_active = is_audio_active(&fft32);

        self.handle_pointer_hover();

        let _morph = if self.role == StageRole::Full {
            self.morph_spring.step(dt, self.theme.reduced_motion)
        } else {
            0.0
        };
        let ws_animating = if self.role == StageRole::Full {
            self.rail_ctrl.step_animations(dt, self.theme.reduced_motion)
        } else {
            false
        };
        let rail_needs_continuous = self.role == StageRole::Full
            && self.rail_ctrl.rail_visible()
            && (!self.morph_spring.is_settled()
                || self.fade_settling
                || ws_animating
                || (audio_active && !self.theme.reduced_motion));

        FrameTick {
            fft32,
            rail_needs_continuous,
        }
    }

    fn handle_scale_changed(&mut self) {
        if !self.session.state.scale_changed {
            return;
        }
        self.session.state.scale_changed = false;
        if let Some(atlas) = self.text_atlas.as_mut() {
            atlas.set_scale_120(self.session.state.fractional_scale_120);
        }
        if self.role == StageRole::Full {
            let missing = self
                .rail_ctrl
                .set_scale_120(self.session.state.fractional_scale_120);
            for req_icon in missing {
                self.ipc_server.broadcast_event(&StageEvent::NeedTrayIcon {
                    item_id: req_icon.item_id,
                    icon_hash: req_icon.icon_hash,
                    target_px: req_icon.target_px,
                });
            }
            self.rail_ctrl.mark_dirty();
            self.rail_dirty = true;
        }
        if self.multi_output.has_secondary_surfaces() {
            self.outputs_dirty = true;
        }
    }

    fn handle_outputs_changed(&mut self) {
        if !self.session.state.outputs_changed {
            return;
        }
        self.session.state.outputs_changed = false;
        let rail_w = rail_cross_thickness_px(&self.theme, self.active_edge);
        let margin = rail_edge_margin_px(&self.theme);
        let _ = self.multi_output.reconcile(
            &mut self.session.state,
            &self.session.compositor,
            &self.session.qh,
            &self.egl,
            self.active_edge,
            self.role == StageRole::Full,
            rail_w,
            margin,
        );
        self.outputs_dirty = true;
        if self.role == StageRole::Full {
            self.rail_ctrl.mark_dirty();
            self.rail_dirty = true;
        }
    }

    fn handle_bg_needs_redraw(&mut self) {
        if !self.session.state.bg_needs_redraw {
            return;
        }
        self.session.state.bg_needs_redraw = false;
        if self.wallpaper_visible {
            self.bg_dirty = true;
        }
        if self.role == StageRole::Full {
            self.rail_ctrl.mark_dirty();
            self.rail_dirty = true;
        }
        if self.multi_output.has_secondary_surfaces() {
            self.outputs_dirty = true;
        }
    }

    fn handle_pointer_actions(&mut self, now: Instant) {
        if self.role != StageRole::Full {
            return;
        }
        let pending_btns = std::mem::take(&mut self.session.state.pending_pointer_buttons);
        let pending_scrolls = std::mem::take(&mut self.session.state.pending_pointer_scrolls);
        let Some(scene) = self.rail_ctrl.last_scene().cloned() else {
            return;
        };
        if !pending_btns.is_empty() {
            self.ipc_server.broadcast_event(&StageEvent::RailAction {
                action: StageRailAction::HoverTargetChanged {
                    target: None,
                    anchor_x: 0,
                    anchor_y: 0,
                },
            });
        }
        for (btn, px, py) in pending_btns {
            if let Some(action) = self.rail_ctrl.input.handle_button_press(&scene, btn, px, py) {
                self.ipc_server
                    .broadcast_event(&StageEvent::RailAction { action });
                self.rail_dirty = true;
            }
        }
        for (dy, px, py) in pending_scrolls {
            if let Some(action) = self
                .rail_ctrl
                .input
                .handle_wheel_scroll(&scene, dy, px, py, now)
            {
                self.ipc_server
                    .broadcast_event(&StageEvent::RailAction { action });
                self.rail_dirty = true;
            }
        }
    }

    fn step_adaptive_fade(&mut self, dt: f32) {
        if !self.fade_settling {
            return;
        }
        let _ = self.adaptive_ctrl.step(dt, self.theme.reduced_motion);
        if self.role == StageRole::Full {
            self.rail_dirty = true;
        }
        if self.multi_output.has_secondary_surfaces() {
            self.outputs_dirty = true;
        }
        if self.adaptive_ctrl.is_settled() {
            self.fade_settling = false;
            self.ipc_server
                .broadcast_event(&StageEvent::AdaptiveFadeChanged {
                    window_adjacent: self.window_adjacent,
                    adaptive_fade: self.adaptive_ctrl.fade_factor(),
                });
        }
    }

    fn handle_pointer_hover(&mut self) {
        if !(self.session.state.needs_redraw && self.role == StageRole::Full) {
            return;
        }
        self.session.state.needs_redraw = false;
        let prev_media_hover = matches!(
            self.rail_ctrl.input.hovered,
            Some(RailHitTarget::MediaCapsule)
        );
        let mut hover_anchor: Option<(String, i32, i32)> = None;
        let hover_changed = if self.session.state.pointer_on_rail {
            if let Some(scene) = self.rail_ctrl.last_scene().cloned() {
                let changed = self.rail_ctrl.input.update_hover(
                    &scene,
                    self.session.state.cursor_x,
                    self.session.state.cursor_y,
                );
                if changed
                    && let Some(hb) =
                        scene.hit_box_at(self.session.state.cursor_x, self.session.state.cursor_y)
                {
                    hover_anchor = Some((
                        hb.target.tooltip_key(),
                        hb.rect.x + hb.rect.width / 2,
                        hb.rect.y + hb.rect.height / 2,
                    ));
                }
                changed
            } else {
                true
            }
        } else {
            self.rail_ctrl.input.clear_hover()
        };
        if hover_changed {
            let (target, anchor_x, anchor_y) = match hover_anchor {
                Some((k, ax, ay)) => (Some(k), ax, ay),
                None => (None, 0, 0),
            };
            self.ipc_server.broadcast_event(&StageEvent::RailAction {
                action: StageRailAction::HoverTargetChanged {
                    target,
                    anchor_x,
                    anchor_y,
                },
            });
        }
        let next_media_hover = matches!(
            self.rail_ctrl.input.hovered,
            Some(RailHitTarget::MediaCapsule)
        );
        if prev_media_hover != next_media_hover {
            self.ipc_server.broadcast_event(&StageEvent::RailAction {
                action: StageRailAction::HoverMediaIsland {
                    entered: next_media_hover,
                },
            });
        }
        self.morph_spring
            .set_target(if self.session.state.pointer_on_rail {
                0.08
            } else {
                0.0
            });
        // Only dirty the rail when pointer entered/left, hovered item changed, or Fresnel cursor moved on rail.
        if hover_changed || self.session.state.pointer_on_rail || !self.morph_spring.is_settled() {
            self.rail_dirty = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{clamp_frame_dt, is_audio_active};
    use std::time::Duration;

    #[test]
    fn clamp_frame_dt_bounds_extremes() {
        assert!((clamp_frame_dt(Duration::ZERO) - (1.0 / 240.0)).abs() < 1e-6);
        assert!((clamp_frame_dt(Duration::from_millis(16)) - 0.016).abs() < 1e-6);
        assert!((clamp_frame_dt(Duration::from_secs(5)) - 0.25).abs() < 1e-6);
    }

    #[test]
    fn is_audio_active_respects_noise_floor() {
        let mut bins = [0.0_f32; 32];
        assert!(!is_audio_active(&bins));
        bins[7] = 0.01;
        assert!(!is_audio_active(&bins));
        bins[7] = 0.015;
        assert!(is_audio_active(&bins));
    }
}
