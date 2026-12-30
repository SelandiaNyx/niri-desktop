//! Card `"appearance-rail-modules"` — Spatial Rail Modules, Clock/Lunar Formats, Control Ordering,
//! and Zero-Script Declarative Status Capsules (`$XDG_STATE_HOME/niridesk/rail-layout.json`).
//!
//! - **What this facade owns**: Thin re-export of `build_rail_modules_card`, delegating to
//!   `helpers`, `lists_refresh`, and `card_build`.
//! - **Does NOT own**: `appearance.json` rail style/edge/telemetry (`shell_layout.rs`) or GTK4
//!   layer-shell rail rendering (`niridesk-shell`).
//! - **Safety invariants**:
//!   - Zero `Rc`/GTK-signal cycles (`WeakSegmentedControl`, `glib::WeakRef`, `std::rc::Weak`,
//!     and `card.connect_destroy` owner teardown).
//!   - All file I/O and IPC execute asynchronously off the GTK main thread via `spawn_scoped`.
//!   - All user-defined capsule labels/targets are sanitized and carry `.nd-user-content`.

mod capsule_options;
mod card_build;
mod helpers;
mod lists_refresh;

#[cfg(test)]
mod tests;

pub(super) use card_build::build_rail_modules_card;
