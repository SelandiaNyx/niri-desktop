//! Pace committed surfaces from real callbacks. A compositor may suppress
//! them for a fully occluded wallpaper. The blend gets one expiry deadline
//! to free its previous framebuffer, never a synthetic animation tick.
//! Reservations own their rollback buffer until an explicit commit or abort.

use std::time::Instant;

use crate::crossfade::{CrossfadePhase, CrossfadeState};
use crate::daemon::{DaemonApp, WaylandOutputState};
use crate::mpv_player::MpvPlayer;

/// Round up to poll's millisecond granularity. Do not use sample() == 1.0:
/// cubic ease-out can round to 1.0f32 before the transition really ends.
fn expiry_ms(state: &CrossfadeState, now: Instant) -> Option<i32> {
    let CrossfadePhase::Blending {
        started_at,
        duration,
    } = state.phase()
    else {
        return None;
    };
    let left = duration.saturating_sub(now.saturating_duration_since(started_at));
    Some(left.as_nanos().div_ceil(1_000_000).min(i32::MAX as u128) as i32)
}

fn next_poll(
    state: &CrossfadeState,
    now: Instant,
    can_draw: bool,
    work_queued: bool,
) -> Option<i32> {
    // eglSwapBuffers can read the Wayland socket. A callback dispatched
    // between rendering and poll must not wait for a second socket event.
    if can_draw && (work_queued || state.is_animating()) {
        Some(0)
    } else {
        expiry_ms(state, now)
    }
}

impl WaylandOutputState {
    pub(super) fn can_draw(&self, require_media: bool) -> bool {
        self.configured
            && !self.closed
            && self.frames.can_draw()
            && self.renderer.is_some()
            && (!require_media || self.active_path.is_some())
    }
}

impl DaemonApp {
    pub(in crate::daemon) fn expire_crossfades(&mut self) {
        let now = Instant::now();
        let due: Vec<_> = self
            .outputs
            .iter()
            .filter_map(|(&key, out)| {
                (!self.reserved(key) && expiry_ms(&out.crossfade, now) == Some(0)).then_some(key)
            })
            .collect();
        for key in due {
            let Some(out) = self.outputs.get_mut(&key) else {
                continue;
            };
            out.crossfade.cancel();
            if let Some(renderer) = out.renderer.as_mut() {
                renderer.release_previous_target(&mut self.egl);
            }
            // Keep the outstanding callback. When it arrives, draw the full
            // current frame once even if playback is paused or static. A
            // different prepare already checks callback proxy identity.
            out.needs_redraw = true;
        }
    }

    pub(in crate::daemon) fn compute_poll_timeout_ms(&self) -> i32 {
        let now = Instant::now();
        let require_media = self.managed.is_some() || self.default_media.is_some();
        self.outputs
            .iter()
            .filter_map(|(&key, out)| {
                if self.reserved(key) {
                    return None;
                }
                if self.managed.is_none()
                    && self.default_media.is_some()
                    && out.pending_initial_load
                    && out.configured
                    && !out.closed
                    && out.renderer.is_some()
                {
                    return Some(0);
                }
                // render_ready_outputs never consumes a stale mpv redraw at
                // finite EOF. Polling that flag would spin on the last frame.
                let video_update = !out.paused
                    && !out.at_eof
                    && out.mpv.as_ref().is_some_and(MpvPlayer::has_pending_work);
                next_poll(
                    &out.crossfade,
                    now,
                    out.can_draw(require_media),
                    out.needs_redraw || video_update,
                )
            })
            .min()
            .unwrap_or(-1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn occlusion_gets_one_deadline_instead_of_fixed_frame_ticks() {
        let now = Instant::now();
        for ms in [1, 300, 5000] {
            let mut fade = CrossfadeState::new();
            fade.begin_blend(now, ms);
            let end = now + Duration::from_millis(ms);
            assert_eq!(next_poll(&fade, now, false, true), Some(ms as i32));
            assert_eq!(
                next_poll(&fade, end - Duration::from_nanos(1), false, true),
                Some(1)
            );
            assert_eq!(next_poll(&fade, end, false, true), Some(0));
            fade.cancel();
            assert_eq!(next_poll(&fade, end, false, true), None);
            assert_eq!(next_poll(&fade, end, true, true), Some(0));
            assert_eq!(next_poll(&fade, end, true, false), None);
        }
    }

    #[test]
    fn no_expiry_while_waiting_for_a_real_frame_or_after_settling() {
        let now = Instant::now();
        let mut fade = CrossfadeState::new();
        fade.arm_after_snapshot(300);
        assert_eq!(
            next_poll(&fade, now + Duration::from_secs(60), false, false),
            None
        );
        assert!(fade.uses_previous_snapshot());
        assert!(fade.notify_first_frame_ready(now));
        assert_eq!(next_poll(&fade, now, true, false), Some(0));
        assert_eq!(next_poll(&fade, now, false, false), Some(300));
        fade.sample(now + Duration::from_millis(300));
        assert_eq!(next_poll(&fade, now, true, false), None);
        fade.begin_blend(now, 0);
        assert_eq!(next_poll(&fade, now, false, false), None);
    }
}
