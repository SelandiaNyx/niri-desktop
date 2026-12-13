//! Smooth `300ms` cubic ease-out GPU crossfade timeline & easing math.
//!
//! Guarantees zero black flashes when transitioning between videos and/or static images:
//! the previous frame stays pinned at `alpha = 0.0` until the incoming media delivers its
//! first valid GPU frame, then blends smoothly from `0.0 -> 1.0` via `ease_out_cubic`.

use std::time::{Duration, Instant};

/// Default crossfade duration in milliseconds (`300ms` cubic ease-out).
pub const DEFAULT_CROSSFADE_MS: u64 = 300;

/// Minimum non-zero crossfade duration when crossfading is enabled.
pub const MAX_CROSSFADE_MS: u64 = 5_000;

/// Cubic ease-out curve: `1.0 - (1.0 - t)^3`, clamped smoothly to `[0.0, 1.0]`.
#[inline]
pub fn ease_out_cubic(t: f64) -> f64 {
    if !t.is_finite() {
        return 1.0;
    }
    let clamped = t.clamp(0.0, 1.0);
    let inv = 1.0 - clamped;
    1.0 - inv * inv * inv
}

/// `f32` convenience helper for GLES shader uniform upload.
#[inline]
pub fn ease_out_cubic_f32(t: f64) -> f32 {
    ease_out_cubic(t) as f32
}

/// Lifecycle state of an output's GPU crossfade transition.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CrossfadePhase {
    /// Settled: only the current texture is visible (`mix = 1.0`).
    Idle,
    /// Snapshot captured (`prev_tex` holds the old frame), waiting for the incoming
    /// media to render its first valid frame before starting the blend clock (`mix = 0.0`).
    AwaitingFirstFrame {
        duration: Duration,
    },
    /// Actively crossfading from `prev_tex` to `curr_tex`.
    Blending {
        started_at: Instant,
        duration: Duration,
    },
}

/// Per-output crossfade state machine.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CrossfadeState {
    phase: CrossfadePhase,
}

impl Default for CrossfadeState {
    fn default() -> Self {
        Self::new()
    }
}

impl CrossfadeState {
    pub const fn new() -> Self {
        Self {
            phase: CrossfadePhase::Idle,
        }
    }

    pub const fn phase(&self) -> CrossfadePhase {
        self.phase
    }

    /// Arm a transition after capturing the previous frame snapshot, waiting until the
    /// incoming media renders its first real frame so no black intermediate frame appears.
    pub fn arm_after_snapshot(&mut self, duration_ms: u64) {
        let clamped_ms = duration_ms.min(MAX_CROSSFADE_MS);
        if clamped_ms == 0 {
            self.phase = CrossfadePhase::Idle;
        } else {
            self.phase = CrossfadePhase::AwaitingFirstFrame {
                duration: Duration::from_millis(clamped_ms),
            };
        }
    }

    /// Begin the crossfade immediately at `now` (e.g. for static images uploaded synchronously
    /// or the moment libmpv renders frame 1 of a newly loaded video).
    pub fn begin_blend(&mut self, now: Instant, duration_ms: u64) {
        let clamped_ms = duration_ms.min(MAX_CROSSFADE_MS);
        if clamped_ms == 0 {
            self.phase = CrossfadePhase::Idle;
        } else {
            self.phase = CrossfadePhase::Blending {
                started_at: now,
                duration: Duration::from_millis(clamped_ms),
            };
        }
    }

    /// Notify that the incoming media has produced its first valid frame at `now`.
    /// Transitions `AwaitingFirstFrame -> Blending` (no-op in other phases).
    pub fn notify_first_frame_ready(&mut self, now: Instant) -> bool {
        if let CrossfadePhase::AwaitingFirstFrame { duration } = self.phase {
            self.phase = CrossfadePhase::Blending {
                started_at: now,
                duration,
            };
            true
        } else {
            false
        }
    }

    /// Cancel an armed transition (e.g., incoming media failed to load) and settle back.
    pub fn cancel(&mut self) {
        self.phase = CrossfadePhase::Idle;
    }

    /// Return `true` while we are actively blending and must request compositor frame callbacks.
    pub fn is_animating(&self) -> bool {
        matches!(self.phase, CrossfadePhase::Blending { .. })
    }

    /// Return `true` if a snapshot is currently held (either waiting for first frame or blending).
    pub fn uses_previous_snapshot(&self) -> bool {
        !matches!(self.phase, CrossfadePhase::Idle)
    }

    /// Evaluate the current crossfade mix weight in `[0.0, 1.0]` at timestamp `now`,
    /// advancing `Blending -> Idle` automatically when `elapsed >= duration`.
    ///
    /// - `0.0` = 100% previous snapshot (`prev_tex`)
    /// - `1.0` = 100% current frame (`curr_tex`)
    pub fn sample(&mut self, now: Instant) -> f32 {
        match self.phase {
            CrossfadePhase::Idle => 1.0,
            CrossfadePhase::AwaitingFirstFrame { .. } => 0.0,
            CrossfadePhase::Blending {
                started_at,
                duration,
            } => {
                if duration.is_zero() {
                    self.phase = CrossfadePhase::Idle;
                    return 1.0;
                }
                let elapsed = now.saturating_duration_since(started_at);
                if elapsed >= duration {
                    self.phase = CrossfadePhase::Idle;
                    return 1.0;
                }
                let linear_t = elapsed.as_secs_f64() / duration.as_secs_f64();
                ease_out_cubic_f32(linear_t)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cubic_ease_out_curve_boundaries_and_monotonicity() {
        assert!((ease_out_cubic(-0.5) - 0.0).abs() < 1e-12);
        assert!((ease_out_cubic(0.0) - 0.0).abs() < 1e-12);
        // 1 - (1 - 0.5)^3 = 1 - 0.125 = 0.875
        assert!((ease_out_cubic(0.5) - 0.875).abs() < 1e-12);
        assert!((ease_out_cubic(1.0) - 1.0).abs() < 1e-12);
        assert!((ease_out_cubic(1.5) - 1.0).abs() < 1e-12);
        assert!((ease_out_cubic(f64::NAN) - 1.0).abs() < 1e-12);

        let mut prev = 0.0;
        for step in 1..=100 {
            let v = ease_out_cubic(f64::from(step) / 100.0);
            assert!(v >= prev, "ease_out_cubic must be monotonic");
            prev = v;
        }
    }

    #[test]
    fn crossfade_state_holds_previous_frame_until_first_frame_then_eases_300ms() {
        let t0 = Instant::now();
        let mut cf = CrossfadeState::new();
        assert_eq!(cf.sample(t0), 1.0);
        assert!(!cf.is_animating());

        // Arm transition; should hold previous frame at mix=0.0 until first frame arrives
        cf.arm_after_snapshot(DEFAULT_CROSSFADE_MS);
        assert!(cf.uses_previous_snapshot());
        assert!(!cf.is_animating());
        assert_eq!(cf.sample(t0 + Duration::from_millis(50)), 0.0);

        // First frame arrives at t1
        let t1 = t0 + Duration::from_millis(60);
        assert!(cf.notify_first_frame_ready(t1));
        assert!(cf.is_animating());
        assert_eq!(cf.sample(t1), 0.0);

        // Midpoint (150ms of 300ms) -> 0.875
        let mid = cf.sample(t1 + Duration::from_millis(150));
        assert!((mid - 0.875).abs() < 1e-5, "expected 0.875 at 150ms, got {mid}");
        assert!(cf.is_animating());

        // Completion (300ms) -> settles to Idle with mix = 1.0
        let end = cf.sample(t1 + Duration::from_millis(300));
        assert_eq!(end, 1.0);
        assert!(!cf.is_animating());
        assert!(!cf.uses_previous_snapshot());
    }
}
