//! Pure, GLib-free countdown state machine for destructive power actions.
//!
//! Responsibilities:
//! - Tracks remaining seconds and normalized progress fraction for countdown prompts
//!   (`3 -> 2 -> 1 -> Complete`), clamping a zero initial duration to 1 second so callers
//!   never divide by zero or skip the confirmation interval accidentally.
//! - Keeps repeated ticks after completion idempotent (`Complete`).
//!
//! Explicit non-responsibilities / safety boundaries:
//! - Owns no GLib timers, GTK widgets, or background threads.
//! - Never executes power actions or touches system state.

/// Result of advancing a destructive countdown by 1 second.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum CountdownTick {
    Running { remaining_secs: u8, fraction: f64 },
    Complete,
}

/// Pure, GLib-free countdown state machine (`3 -> 2 -> 1 -> Complete`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CountdownState {
    total_secs: u8,
    remaining_secs: u8,
}

impl CountdownState {
    pub(crate) const fn new(total_secs: u8) -> Self {
        let clamped = if total_secs == 0 { 1 } else { total_secs };
        Self {
            total_secs: clamped,
            remaining_secs: clamped,
        }
    }

    pub(crate) const fn remaining_secs(self) -> u8 {
        self.remaining_secs
    }

    pub(crate) fn fraction(self) -> f64 {
        (f64::from(self.remaining_secs) / f64::from(self.total_secs)).clamp(0.0, 1.0)
    }

    pub(crate) fn tick(&mut self) -> CountdownTick {
        if self.remaining_secs <= 1 {
            self.remaining_secs = 0;
            CountdownTick::Complete
        } else {
            self.remaining_secs -= 1;
            CountdownTick::Running {
                remaining_secs: self.remaining_secs,
                fraction: self.fraction(),
            }
        }
    }
}
