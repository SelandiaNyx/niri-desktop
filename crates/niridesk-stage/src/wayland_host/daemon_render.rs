//! On-demand surface rendering, async color-field PBO polling, and idle `libc::poll()` wait.
//!
//! # Responsibilities
//! - Renders the static background wallpaper on demand (without `wl_surface::frame` callbacks so
//!   occluded wallpapers never wedge blur/color-field updates).
//! - Polls non-blocking `64x36` PBO color-field readbacks and broadcasts updates over IPC.
//! - Renders the single tight-edge primary rail (`StageRole::Full`) with strict Idle 0 FPS
//!   (`wl_surface::frame` armed only while animations or live FFT frames are genuinely active).
//! - Re-renders secondary per-output surfaces on multi-output setups and computes optimal poll
//!   timeouts (`-1` when completely idle/settled).
//!
//! # Non-Responsibilities
//! - Does NOT initialize EGL/Wayland globals or process pointer/IPC input events.

use std::time::Instant;

use niridesk_protocol::stage::{StageEvent, StageRole};

use crate::rail::rail_edge_margin_px;

use super::RAIL_SHADOW_PAD_PX;
use super::daemon_events::FrameTick;
use super::daemon_init::DaemonRuntime;
use super::dispatch::SurfaceKind;
use super::signal_and_poll::poll_daemon_once;
use super::surfaces::apply_rail_regions;

/// Compute the `libc::poll()` timeout in milliseconds for strict Idle 0 FPS behavior.
///
/// Returns `-1` (block indefinitely) when idle with no pending PBO readback, animation, FFT
/// watch, or overlay expiry timer.
pub(super) fn compute_poll_timeout_ms(
    active_pbo: bool,
    fade_settling: bool,
    rail_needs_continuous: bool,
    fft_idle_watch: bool,
    overlay_timeout_ms: Option<i32>,
) -> i32 {
    let base_timeout_ms = if active_pbo || fade_settling || rail_needs_continuous {
        4
    } else if fft_idle_watch {
        250
    } else {
        -1
    };
    match overlay_timeout_ms {
        Some(osd_ms) if base_timeout_ms < 0 => osd_ms,
        Some(osd_ms) => base_timeout_ms.min(osd_ms),
        None => base_timeout_ms,
    }
}

impl DaemonRuntime {
    /// Execute background, async PBO color-field, primary rail, and secondary output render steps.
    pub(super) fn render_dirty_surfaces(&mut self, tick: &FrameTick) -> Result<(), String> {
        self.render_background_if_dirty()?;
        self.poll_color_field_pbo();
        self.render_primary_rail_if_due(tick)?;
        self.render_secondary_outputs_if_dirty(&tick.fft32);
        Ok(())
    }

    fn render_background_if_dirty(&mut self) -> Result<(), String> {
        // Render background wallpaper surface on demand when dirty (NO `wl_surface::frame`
        // callback so occluded static wallpapers never wedge blur/color-field updates or spin!).
        if !(self.wallpaper_visible && self.bg_dirty) {
            return Ok(());
        }
        self.bg_dirty = false;
        let (bw, bh) = self
            .session
            .state
            .phys_size(self.session.state.bg_logical_w, self.session.state.bg_logical_h);
        self.egl.make_current(&self.bg_surface)?;
        if bw != self.bg_surface.width() || bh != self.bg_surface.height() {
            self.egl
                .resize_window_surface(&mut self.bg_surface, bw, bh);
        }
        self.pipeline.ensure_blur_pyramid(bw, bh)?;
        if let Some(vp) = self.session.bg_viewport.as_ref() {
            vp.set_destination(self.session.state.bg_logical_w, self.session.state.bg_logical_h);
        } else if self.session.state.fractional_mgr.is_none() {
            self.session
                .bg_wl_surface
                .set_buffer_scale(self.session.state.integer_output_scale);
        }
        self.pipeline
            .render_background_surface(bw, bh, &self.theme);
        self.egl.swap_buffers(&self.bg_surface)?;
        Ok(())
    }

    fn poll_color_field_pbo(&mut self) {
        // Poll non-blocking async `64×36` PBO readback fence (zero `glFinish()`!).
        if self.pipeline.has_pending_pbo_readback() {
            if let Some(frame) = self.pipeline.poll_color_field_ready() {
                if let Some(cf_path) = self.pending_color_field_path.take() {
                    let seeds_hex = frame.seeds.iter().map(|c| c.to_hex()).collect();
                    let edge_luma_p95_permille = self.pipeline.edge_luma_p95_ubo_permille();
                    let mean_luma_permille = if frame.mean_luma.is_finite() {
                        (frame.mean_luma.clamp(0.0, 1.0) * 1000.0).round() as u16
                    } else {
                        0
                    };
                    let scene_cut = self.pipeline.last_color_field_scene_cut();
                    self.ipc_server
                        .broadcast_event(&StageEvent::ColorFieldUpdated {
                            path: cf_path,
                            seeds_hex,
                            edge_luma_p95_permille,
                            mean_luma_permille,
                            scene_cut,
                        });
                }
                if self.role == StageRole::Full && self.rail_ctrl.rail_visible() {
                    self.rail_dirty = true;
                }
            }
        } else {
            self.pending_color_field_path = None;
        }
    }

    fn render_primary_rail_if_due(&mut self, tick: &FrameTick) -> Result<(), String> {
        // Render single tight-edge optical rail surface (`StageRole::Full` only, strict Idle 0 FPS).
        let (Some(rs), Some(rail_wl)) = (
            self.rail_surface.as_mut(),
            self.session.rail_wl_surface.as_ref(),
        ) else {
            return Ok(());
        };
        if !self.rail_ctrl.rail_visible()
            || self.rail_hidden_committed
            || !(self.rail_dirty || tick.rail_needs_continuous)
            || self.session.state.rail_frame_cb_pending
        {
            return Ok(());
        }
        self.rail_dirty = false;
        self.egl.make_current(rs)?;
        let scene = self
            .rail_ctrl
            .rebuild_scene(
                &self.theme,
                self.active_edge,
                self.session.state.bg_logical_w,
                self.session.state.bg_logical_h,
                rail_edge_margin_px(&self.theme),
                RAIL_SHADOW_PAD_PX,
            )
            .clone();
        self.layout = scene.geometry.clone();
        self.session.state.layout = Some(self.layout.clone());
        let (cur_w, cur_h) = self
            .session
            .state
            .phys_size(self.layout.surface_width, self.layout.surface_height);
        if cur_w != rs.width() || cur_h != rs.height() {
            self.egl.resize_window_surface(rs, cur_w, cur_h);
        }
        if let Some(vp) = self.session.rail_viewport.as_ref() {
            vp.set_destination(self.layout.surface_width, self.layout.surface_height);
        } else if self.session.state.fractional_mgr.is_none() {
            rail_wl.set_buffer_scale(self.session.state.integer_output_scale);
        }
        apply_rail_regions(
            &self.session.state,
            &self.session.compositor,
            &self.session.qh,
            rail_wl,
            self.session.rail_blur_effect.as_ref(),
            &self.layout,
        );
        let cursor_xy = if self.session.state.pointer_on_rail {
            [
                if self.session.state.cursor_x.is_finite() {
                    self.session.state.cursor_x as f32
                } else {
                    0.0
                },
                if self.session.state.cursor_y.is_finite() {
                    self.session.state.cursor_y as f32
                } else {
                    0.0
                },
            ]
        } else {
            [
                self.layout.rail_width_px as f32 * 0.5,
                self.layout.surface_height as f32 * 0.5,
            ]
        };
        let _ = self.pipeline.render_rail_surface(
            rs.width(),
            rs.height(),
            &self.layout,
            &self.theme,
            self.adaptive_ctrl.fade_factor(),
            0.0,
            cursor_xy,
            &tick.fft32,
        );
        if let Some(atlas) = self.text_atlas.as_mut() {
            self.pipeline.render_rail_ui_overlay(
                rs.width(),
                rs.height(),
                &scene,
                atlas,
                &mut self.rail_ctrl.icons,
            );
        }
        // Strict Idle 0 FPS: only arm `wl_surface::frame` if another animation/FFT frame is genuinely needed.
        if tick.rail_needs_continuous {
            let cb = rail_wl.frame(&self.session.qh, SurfaceKind::Rail);
            self.session.state.rail_frame_cb = Some(cb);
            self.session.state.rail_frame_cb_pending = true;
            self.session.state.rail_frame_cb_ready = false;
        }
        self.egl.swap_buffers(rs)?;
        Ok(())
    }

    fn render_secondary_outputs_if_dirty(&mut self, fft32: &[f32; 32]) {
        // Re-render secondary per-output surfaces when dirty (0 ops on single-output systems).
        if !self.outputs_dirty {
            return;
        }
        self.outputs_dirty = false;
        if !self.multi_output.has_secondary_surfaces() {
            return;
        }
        self.multi_output.render_backgrounds(
            &self.session.state,
            &self.egl,
            &self.pipeline,
            &self.theme,
            self.wallpaper_visible,
        );
        if self.role == StageRole::Full
            && let Some(atlas) = self.text_atlas.as_mut()
        {
            self.multi_output.render_rails(
                &self.session.state,
                &self.session.compositor,
                &self.session.qh,
                &self.egl,
                &mut self.pipeline,
                &mut self.rail_ctrl,
                atlas,
                &self.theme,
                self.active_edge,
                self.adaptive_ctrl.fade_factor(),
                fft32,
            );
        }
    }

    /// Block inside `libc::poll()` with timeout `-1` when completely idle/settled.
    pub(super) fn poll_once(&mut self, rail_needs_continuous: bool) -> Result<(), String> {
        let active_pbo = self.pipeline.has_pending_pbo_readback();
        let fft_idle_watch = self.fft_monitor.is_some()
            && self.rail_ctrl.rail_visible()
            && !self.theme.reduced_motion;
        let overlay_timeout = self.overlay_host.next_poll_timeout_ms(Instant::now());
        let timeout_ms = compute_poll_timeout_ms(
            active_pbo,
            self.fade_settling,
            rail_needs_continuous,
            fft_idle_watch,
            overlay_timeout,
        );

        poll_daemon_once(
            &self.session.conn,
            &mut self.session.eq,
            &mut self.session.state,
            &self.signal_pipe,
            &mut self.ipc_server,
            timeout_ms,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::compute_poll_timeout_ms;

    #[test]
    fn poll_timeout_blocks_indefinitely_when_idle() {
        assert_eq!(compute_poll_timeout_ms(false, false, false, false, None), -1);
    }

    #[test]
    fn poll_timeout_uses_active_and_fft_cadences() {
        assert_eq!(compute_poll_timeout_ms(true, false, false, true, None), 4);
        assert_eq!(compute_poll_timeout_ms(false, true, false, false, None), 4);
        assert_eq!(compute_poll_timeout_ms(false, false, true, false, None), 4);
        assert_eq!(compute_poll_timeout_ms(false, false, false, true, None), 250);
    }

    #[test]
    fn poll_timeout_merges_overlay_expiry_timer() {
        assert_eq!(
            compute_poll_timeout_ms(false, false, false, false, Some(120)),
            120
        );
        assert_eq!(
            compute_poll_timeout_ms(false, false, false, true, Some(80)),
            80
        );
        assert_eq!(
            compute_poll_timeout_ms(false, false, false, true, Some(500)),
            250
        );
        assert_eq!(
            compute_poll_timeout_ms(false, false, true, false, Some(50)),
            4
        );
    }
}
