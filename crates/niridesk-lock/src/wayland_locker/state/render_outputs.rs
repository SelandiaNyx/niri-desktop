//! Lock-surface binding, animation visual-state derivation, and SHM frame rendering
//! for `LockerState`.
//!
//! - **Owns**: deduplicated/bounded output tracking (`MAX_LOCK_OUTPUTS`), visual auth state,
//!   backdrop cache reuse, and triple-buffered `wl_shm` frame submission.
//! - **Does not own**: PAM authentication (`auth_pam.rs`) or input/global removal
//!   (`input_and_globals.rs`).
//! - **Invariant**: never commit `wl_surface` before `ext_session_lock_surface_v1.configure`
//!   + `ack_configure`, and never overwrite a busy triple-buffer slot.

use std::time::Instant;

use wayland_client::QueueHandle;
use wayland_client::protocol::{wl_output, wl_shm};

use super::{LockerState, MAX_LOCK_OUTPUTS};
use crate::renderer::{
    AuthVisualState, BackdropCache, LockFrameExtras, LockFrameParams, error_shake_offset_px,
    load_wallpaper_pixbuf, render_into_shm_buffer_full,
};
use crate::state_loader::ClockSnapshot;
use crate::wayland_locker::shm_surface::{
    ERROR_BANNER_DURATION, LockedOutputSurface, SHAKE_DURATION, ShmBufferSlot,
    select_free_buffer_slot,
};

/// Returns `true` when `candidate` is not already queued and total tracked outputs remain
/// strictly below [`MAX_LOCK_OUTPUTS`].
pub(in crate::wayland_locker) fn should_accept_pending_output(
    existing_count: usize,
    pending_names: impl IntoIterator<Item = u32>,
    candidate: u32,
) -> bool {
    let mut pending_len = 0usize;
    for name in pending_names {
        if name == candidate {
            return false;
        }
        pending_len = pending_len.saturating_add(1);
    }
    existing_count.saturating_add(pending_len) < MAX_LOCK_OUTPUTS
}

impl LockerState {
    pub(in crate::wayland_locker) fn bind_lock_surface_for_output(
        &mut self,
        output_name: u32,
        output: wl_output::WlOutput,
        qh: &QueueHandle<Self>,
    ) {
        let already_bound = self.outputs.contains_key(&output_name);
        let can_accept = !already_bound
            && should_accept_pending_output(
                self.outputs.len(), self.pending_outputs.iter().map(|(n, _)| *n), output_name,
            );
        if !can_accept {
            if wayland_client::Proxy::version(&output) >= 3 {
                output.release();
            }
            return;
        }
        let (Some(comp), Some(session_lock)) = (&self.compositor, &self.session_lock) else {
            self.pending_outputs.push((output_name, output));
            return;
        };

        let wl_surface = comp.create_surface(qh, ());
        let viewport = self.viewporter.as_ref().map(|vp| vp.get_viewport(&wl_surface, qh, ()));
        let fractional_scale = self
            .fractional_manager
            .as_ref()
            .map(|fm| fm.get_fractional_scale(&wl_surface, qh, output_name));
        // Note per `ext-session-lock-v1`: NEVER commit `wl_surface` before `ack_configure`!
        let lock_surface = session_lock.get_lock_surface(&wl_surface, &output, qh, output_name);

        self.outputs.insert(
            output_name,
            LockedOutputSurface {
                output, wl_surface, lock_surface, viewport, fractional_scale,
                logical_width: 0, logical_height: 0, buffer_scale_int: 1,
                preferred_scale_120: None, configured: false, deferred_redraw: false,
                slots: [None, None, None], backdrop: None, media_hit_targets: None,
                proxies_destroyed: false,
            },
        );
    }

    pub(in crate::wayland_locker) fn current_auth_visual_state(&self, now: Instant) -> AuthVisualState {
        if self.verifying {
            let phase = if self.theme.reduced_motion {
                0.5
            } else {
                self.verifying_started
                    .map(|t0| now.saturating_duration_since(t0).as_secs_f64() * 1.4)
                    .unwrap_or(0.0)
                    .fract()
            };
            return AuthVisualState::Verifying { char_count: self.verifying_char_count, spinner_phase: phase };
        }
        if let Some(err_t0) = self.error_started {
            let elapsed = now.saturating_duration_since(err_t0);
            if elapsed < ERROR_BANNER_DURATION {
                let shake = error_shake_offset_px(
                    elapsed.as_secs_f64(), SHAKE_DURATION.as_secs_f64(), self.theme.reduced_motion,
                );
                return AuthVisualState::Error { failed_attempts: self.failed_attempts, shake_offset_px: shake };
            }
        }
        if !self.password.is_empty() {
            AuthVisualState::Typing { char_count: self.password.char_count() }
        } else {
            let breath = if self.theme.reduced_motion {
                0.25
            } else {
                (now.saturating_duration_since(self.start_instant).as_secs_f64() / 3.8).fract()
            };
            AuthVisualState::Idle { breath_phase: breath }
        }
    }

    pub(in crate::wayland_locker) fn is_animating(&self, now: Instant) -> bool {
        if self.verifying {
            return !self.theme.reduced_motion;
        }
        if let Some(err_t0) = self.error_started
            && now.saturating_duration_since(err_t0) < SHAKE_DURATION
            && !self.theme.reduced_motion
        {
            return true;
        }
        false
    }

    pub(in crate::wayland_locker) fn render_all_configured_outputs(&mut self, qh: &QueueHandle<Self>) {
        let Some(shm) = self.shm.clone() else {
            return;
        };
        let now = Instant::now();
        let clock = ClockSnapshot::now_for_locale(self.locale);
        let auth_visual = self.current_auth_visual_state(now);

        let keys: Vec<u32> = self.outputs.keys().copied().collect();
        for name in keys {
            self.render_single_output(name, &shm, qh, &clock, &auth_visual);
        }
        self.needs_redraw = false;
    }

    pub(in crate::wayland_locker) fn render_single_output(
        &mut self,
        output_name: u32,
        shm: &wl_shm::WlShm,
        qh: &QueueHandle<Self>,
        clock: &ClockSnapshot,
        auth_visual: &AuthVisualState,
    ) {
        let Some(out) = self.outputs.get_mut(&output_name) else {
            return;
        };
        if !out.configured || out.logical_width == 0 || out.logical_height == 0 {
            return;
        }
        let (phys_w, phys_h, scale_factor) = out.physical_dimensions();

        // Rebuild cached wallpaper backdrop only if physical output resolution changed,
        // sharing the decoded source `Pixbuf` across all configured outputs.
        let needs_backdrop = out
            .backdrop
            .as_ref()
            .is_none_or(|b| b.dimensions() != (phys_w, phys_h));
        if needs_backdrop {
            if self.decoded_wallpaper.is_none() {
                let pb = self
                    .wallpaper_path
                    .as_deref()
                    .and_then(|p| load_wallpaper_pixbuf(p).ok());
                self.decoded_wallpaper = Some(pb);
            }
            let shared_pb = self.decoded_wallpaper.as_ref().and_then(|o| o.as_ref());
            let Some(out) = self.outputs.get_mut(&output_name) else {
                return;
            };
            match BackdropCache::build_with_pixbuf(
                phys_w, phys_h, scale_factor, &self.theme, shared_pb,
            ) {
                Ok(cache) => out.backdrop = Some(cache),
                Err(err) => {
                    tracing::error!(error = %err, "failed to build lockscreen backdrop");
                    return;
                }
            }
        }
        let Some(out) = self.outputs.get_mut(&output_name) else {
            return;
        };

        // Pick a free triple-buffer slot (`0`, `1`, or `2`). If all 3 buffers are still held by
        // the compositor, never overwrite/destroy busy slot 0; defer redraw until `wl_buffer.release`.
        let Some(chosen_idx) = select_free_buffer_slot(&out.slots) else {
            out.deferred_redraw = true;
            self.needs_redraw = true;
            return;
        };
        out.deferred_redraw = false;

        let needs_alloc = out.slots[chosen_idx]
            .as_ref()
            .is_none_or(|s| s.width != phys_w || s.height != phys_h);
        if needs_alloc {
            match ShmBufferSlot::allocate(shm, qh, output_name, chosen_idx, phys_w, phys_h) {
                Ok(slot) => out.slots[chosen_idx] = Some(slot),
                Err(err) => {
                    tracing::error!(error = %err, "failed to allocate Wayland SHM lock buffer");
                    return;
                }
            }
        }
        let (Some(backdrop), Some(slot)) = (&out.backdrop, &mut out.slots[chosen_idx]) else {
            return;
        };

        let params = LockFrameParams {
            theme: &self.theme, username: &self.username, clock, auth_state: auth_visual.clone(),
            caps_lock_active: self.caps_lock_active, layout_short_name: self.active_layout_short.as_deref(),
            scale_factor, locale: self.locale,
        };
        let active_media = (!self.hide_media).then_some(self.status_snapshot.media.as_ref()).flatten();
        let extras = LockFrameExtras {
            battery: self.status_snapshot.battery.as_ref(),
            media: active_media,
            hovered_media_btn: (self.pointer_output == Some(output_name))
                .then_some(self.hovered_media_btn)
                .flatten(),
        };
        let targets = match render_into_shm_buffer_full(
            slot.as_mut_slice(), backdrop, &params, self.last_error_message.as_deref(), extras,
        ) {
            Ok(t) => t,
            Err(err) => {
                tracing::error!(error = %err, "failed to paint lockscreen SHM buffer");
                return;
            }
        };
        out.media_hit_targets = targets;

        if let Some(vp) = &out.viewport {
            let dst_w = out.logical_width.clamp(1, i32::MAX as u32) as i32;
            let dst_h = out.logical_height.clamp(1, i32::MAX as u32) as i32;
            vp.set_destination(dst_w, dst_h);
            out.wl_surface.set_buffer_scale(1);
        } else {
            out.wl_surface.set_buffer_scale(out.buffer_scale_int.clamp(1, 4));
        }
        slot.busy = true;
        out.wl_surface.attach(Some(&slot.buffer), 0, 0);
        out.wl_surface.damage_buffer(0, 0, phys_w, phys_h);
        out.wl_surface.commit();
    }
}
