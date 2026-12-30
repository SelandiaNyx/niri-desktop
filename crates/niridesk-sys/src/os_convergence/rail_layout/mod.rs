//! Distributed Spatial Rail layout configuration, clock/lunar formatting, and zero-script
//! declarative status capsule evaluation (`$XDG_STATE_HOME/niridesk/rail-layout.json`).
//!
//! - [`config`]: Schema types (`RailClockFormat`, `RailControlSlot`, `DeclarativeProbeKind`,
//!   `DeclarativeStatusCapsule`, `RailLayoutConfig`), validation and passive reads. Writes and undo
//!   belong to `crate::RailLayoutDocument`.
//! - [`clock_format`]: Shared single-language Gregorian + Chinese lunar clock formatting for both
//!   GTK4 `SpatialRailSurface` and `niridesk-stage`.
//! - [`probes`]: Zero-script declarative status probe evaluator (`SystemdUnit`, `LocalTcpPort`,
//!   `SysfsThermal`, `FileText`) with strict timeouts, byte caps, and symlink/traversal guards.

pub mod clock_format;
pub mod config;
pub mod probes;

pub use clock_format::{FormattedRailClock, format_rail_clock};
pub use config::{
    DeclarativeProbeKind, DeclarativeStatusCapsule, MAX_CAPSULE_INTERVAL_SECS,
    MAX_CAPSULE_PROBE_BYTES, MAX_DECLARATIVE_CAPSULES, MIN_CAPSULE_INTERVAL_SECS, RailClockFormat,
    RailControlSlot, RailLayoutConfig, default_rail_layout_path, is_valid_capsule_id,
    is_valid_systemd_unit, is_valid_thermal_zone_query,
};
pub use probes::{
    EvaluatedRailCapsule, RailProbeDetail, RailUnitState, evaluate_declarative_capsule,
    evaluate_declarative_capsule_in, evaluate_enabled_capsules,
};
