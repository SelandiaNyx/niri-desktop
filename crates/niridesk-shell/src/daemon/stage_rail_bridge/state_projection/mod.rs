//! Pure metadata projection transforming [`ShellModel`] into compact [`StageRailState`] and
//! [`StageRequest::SetTheme`] snapshots (zero raw pixel arrays, zero GTK references).
//!
//! - [`hashing`]: deterministic non-zero FNV-1a hashes, SNI icon preference, and desktop matching.
//! - [`sanitize`]: whitespace/Bidi/control sanitization and finite-float clamping helpers.
//! - [`telemetry`]: telemetry snapshot extraction into Stage-ready percentages and labels.
//! - [`sections`]: workspace, running app, media, tray, and cast-badge projection helpers.
//! - [`rail_state`]: full `StageRailState` and `StageRequest::SetTheme` projection builders.

mod hashing;
mod rail_state;
mod sanitize;
mod sections;
mod telemetry;

#[cfg(test)]
mod tests;

pub(crate) use hashing::match_desktop_app_for_stage;
#[cfg(test)]
pub(crate) use hashing::compute_tray_icon_hash;
pub(super) use hashing::{
    FNV1A_OFFSET_BASIS, fnv1a_update, preferred_sni_icon_name, sni_pixmap_has_visible_pixels,
};
pub(crate) use rail_state::{build_stage_rail_state, build_stage_set_theme_request};
#[cfg(test)]
pub(super) use telemetry::extract_telemetry_metrics;
