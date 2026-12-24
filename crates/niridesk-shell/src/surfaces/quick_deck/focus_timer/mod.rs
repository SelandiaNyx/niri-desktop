//! Compact Focus / Pomodoro & 20-20-20 Eye-Break Timer Capsule for `Quick Control Deck`.
//!
//! ## Submodules
//! - [`rail_bus`]: Weak-referenced ambient `Spatial Rail` badge broadcast bus.
//! - [`state`]: Pure `Instant`-driven timer state machine, presets, and locale-pure formatters.
//! - [`runtime`]: Zero-idle-CPU GLib scheduling and widget synchronization.
//! - [`section_ui`]: Collapsible `.nd-bento-card` GTK4 widget construction & `Drop` cleanup.
//!
//! ## Safety & Degradation Boundaries
//! - Uses `saturating_duration_since` and clamped ratios so monotonic clock quirks never panic.
//! - Cleans up both GLib `SourceId` handles on `Drop` so no dangling timer callbacks linger.

mod rail_bus;
mod runtime;
mod section_ui;
mod state;

#[cfg(test)]
mod tests;

pub(crate) use self::rail_bus::{
    FocusTimerRailBadge, RailBadgeCallback, current_rail_badge_label, subscribe_rail_badge,
};
pub(crate) use self::section_ui::FocusTimerSection;
#[cfg(test)]
pub(super) use self::state::{
    FOCUS_TIMER_NOTIF_EXT_ID, FocusCompletion, FocusPhase, FocusPreset, FocusRunStatus,
    FocusTimerState, build_completion_notification, format_completed_sessions,
    format_countdown_mm_ss, format_status_caption,
};
