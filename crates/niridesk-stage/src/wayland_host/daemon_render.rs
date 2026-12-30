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

/// Frames are paced by the compositor. PipeWire wakes idle rails through
/// an eventfd. Only a pending GL readback or a fade without a rail has no
/// event to wait for. Overlay expiry is an independent one-shot deadline.
pub(super) fn compute_poll_timeout_ms(
    active_pbo: bool,
    unpaced_fade: bool,
    overlay_timeout_ms: Option<i32>,
) -> i32 {
    let base_timeout_ms = if active_pbo || unpaced_fade { 4 } else { -1 };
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
        // A shared content change dirties every rail exactly once. A view
        // waiting for its own frame callback retains its local dirty bit.
        if std::mem::take(&mut self.rail_dirty) {
            for view in self.session.state.rail_views.values_mut() {
                view.dirty = true;
            }
        }
        self.render_primary_rail_if_due(tick)?;
        self.render_secondary_outputs_if_dirty(tick);
        Ok(())
    }

    fn render_background_if_dirty(&mut self) -> Result<(), String> {
        // Render background wallpaper surface on demand when dirty (NO `wl_surface::frame`
        // callback so occluded static wallpapers never wedge blur/color-field updates or spin!).
        if !(self.session.state.bg_configured && self.wallpaper_visible && self.bg_dirty) {
            return Ok(());
        }
        self.bg_dirty = false;
        let (bw, bh) = self.session.state.phys_size(
            self.session.state.bg_logical_w,
            self.session.state.bg_logical_h,
        );
        self.egl.make_current(&self.bg_surface)?;
        if bw != self.bg_surface.width() || bh != self.bg_surface.height() {
            self.egl.resize_window_surface(&mut self.bg_surface, bw, bh);
        }
        self.pipeline.ensure_blur_pyramid(bw, bh)?;
        if let Some(vp) = self.session.primary.bg.viewport.as_ref() {
            vp.set_destination(
                self.session.state.bg_logical_w,
                self.session.state.bg_logical_h,
            );
        } else if self.session.state.fractional_mgr.is_none() {
            self.session
                .primary
                .bg
                .surface
                .set_buffer_scale(self.session.state.integer_output_scale);
        }
        self.pipeline.render_background_surface(bw, bh, &self.theme);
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
            self.session.primary.rail.as_ref().map(|r| &r.surface),
        ) else {
            return Ok(());
        };
        let Some(reg) = self.session.state.bound_output else {
            return Ok(());
        };
        let Some(view) = self.session.state.rail_views.get(&reg) else {
            return Ok(());
        };
        if (self.wallpaper_visible && !self.session.state.bg_configured)
            || view.configured.is_none()
            || !self.rail_ctrl.rail_visible()
            || !(view.dirty || tick.rail_needs_continuous)
            || view.frame.is_some()
        {
            return Ok(());
        }
        self.egl.make_current(rs)?;
        let hovered = self.session.state.pointer_output == Some(reg);
        let scene = self.rail_ctrl.scene_for(
            &self.theme,
            self.active_edge,
            super::multi_output::resolve_rail_logical_size(
                &self.session.state,
                reg,
                self.active_edge,
            ),
            rail_edge_margin_px(&self.theme),
            RAIL_SHADOW_PAD_PX,
            hovered,
        );
        self.layout = scene.geometry.clone();
        self.session.state.layout = Some(self.layout.clone());
        let (cur_w, cur_h) = self
            .session
            .state
            .phys_size(self.layout.surface_width, self.layout.surface_height);
        if cur_w != rs.width() || cur_h != rs.height() {
            self.egl.resize_window_surface(rs, cur_w, cur_h);
        }
        if let Some(vp) = self
            .session
            .primary
            .rail
            .as_ref()
            .and_then(|r| r.viewport.as_ref())
        {
            vp.set_destination(self.layout.surface_width, self.layout.surface_height);
        } else if self.session.state.fractional_mgr.is_none() {
            rail_wl.set_buffer_scale(self.session.state.integer_output_scale);
        }
        apply_rail_regions(
            &self.session.state,
            &self.session.compositor,
            &self.session.qh,
            rail_wl,
            self.session
                .primary
                .rail
                .as_ref()
                .and_then(|r| r.blur.as_ref()),
            &self.layout,
        );
        let cursor_xy = if hovered {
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
                self.layout.surface_width as f32 * 0.5,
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
        let frame = tick
            .rail_needs_continuous
            .then(|| rail_wl.frame(&self.session.qh, SurfaceKind::Rail).into());
        self.egl.swap_buffers(rs)?;
        self.rail_ctrl.mark_presented();
        if let Some(view) = self.session.state.rail_views.get_mut(&reg) {
            view.frame = frame;
            view.scene = Some(scene);
            view.dirty = tick.rail_needs_continuous;
        }
        Ok(())
    }

    fn render_secondary_outputs_if_dirty(&mut self, tick: &FrameTick) {
        let redraw_wallpaper = std::mem::take(&mut self.outputs_dirty);
        if !self.multi_output.has_secondary_surfaces() {
            return;
        }
        if redraw_wallpaper && self.wallpaper_visible {
            self.multi_output.render_backgrounds(
                &self.session.state,
                &self.egl,
                &self.pipeline,
                &self.theme,
            );
        }
        if self.role == StageRole::Full {
            self.multi_output.render_rails(
                &mut self.session.state,
                &self.session.compositor,
                &self.session.qh,
                &self.egl,
                &mut self.pipeline,
                &mut self.rail_ctrl,
                self.text_atlas.as_mut(),
                &self.theme,
                self.active_edge,
                self.adaptive_ctrl.fade_factor(),
                tick,
            );
        }
    }

    /// Block inside `libc::poll()` with timeout `-1` when completely idle/settled.
    pub(super) fn poll_once(&mut self, rail_needs_continuous: bool) -> Result<(), String> {
        let active_pbo = self.pipeline.has_pending_pbo_readback();
        let frame_pending = self.session.state.any_frame_pending();
        let audio = self
            .fft_monitor
            .as_ref()
            .and_then(|mon| mon.prepare_poll(rail_needs_continuous && frame_pending));
        let timeout_ms = compute_poll_timeout_ms(
            active_pbo,
            self.fade_settling && !frame_pending,
            self.overlay_host.next_poll_timeout_ms(Instant::now()),
        );
        poll_daemon_once(
            &self.session.conn,
            &mut self.session.eq,
            &mut self.session.state,
            &self.signal_pipe,
            &mut self.ipc_server,
            audio,
            timeout_ms,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::compute_poll_timeout_ms;

    #[test]
    fn no_idle_timer_even_with_an_audio_monitor() {
        assert_eq!(compute_poll_timeout_ms(false, false, None), -1);
        assert_eq!(compute_poll_timeout_ms(true, false, None), 4);
        assert_eq!(compute_poll_timeout_ms(false, true, None), 4);
    }

    #[test]
    fn overlay_retains_its_full_deadline_unless_other_work_is_due() {
        assert_eq!(compute_poll_timeout_ms(false, false, Some(500)), 500);
        assert_eq!(compute_poll_timeout_ms(false, false, Some(0)), 0);
        assert_eq!(compute_poll_timeout_ms(false, true, Some(50)), 4);
        assert_eq!(compute_poll_timeout_ms(true, false, Some(1)), 1);
    }
}
