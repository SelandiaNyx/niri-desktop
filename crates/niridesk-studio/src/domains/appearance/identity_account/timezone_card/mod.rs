//! Domain 1 Sub-tab 4 — OS Identity, RFC-1123 Hostname & NTP Sync Card (`"appearance-timezone"`).
//!
//! - **Owns**: Thin `build_timezone_card` facade coordinating:
//!   - `format` — pure timezone fallback resolution, NTP badge mapping, and dual-locale Polkit
//!     feedback formatters (headless-testable).
//!   - `layout` — card chrome, OS identity grid, Hostname & NTP rows, and read-only guard setup.
//!   - `wiring` — `glib::WeakRef`-backed async `probe_system_identity()`, NTP toggle, and
//!     confirmed Polkit hostname application handlers.
//!     Delegates dual-clock live preview and OS/bar timezone controls to `super::timezone_controls`.
//! - **Does NOT own**: User account / login shell (`user_account_card/`) or greeter wallpaper
//!   sync (`greeter_wallpaper.rs`).
//! - **Fault-isolation & safety boundaries**: Polkit calls run off the UI thread with explicit
//!   confirmation for hostname changes and skip mutations in `runtime.read_only_mode`; closures
//!   hold `glib::WeakRef` handles so destroyed cards avoid reference cycles and stale updates.

use std::rc::Rc;

use niridesk_ipc::UiLocale;

use super::timezone_controls::attach_dual_timezone_section;
use crate::domains::DomainCoordinator;
use crate::runtime::{StudioInitialData, StudioRuntime};

mod format;
mod layout;
#[cfg(test)]
mod tests;
mod wiring;

/// Build Card `"appearance-timezone"` for OS identity, hostname, NTP, and dual timezones.
pub(in crate::domains::appearance) fn build_timezone_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let resolved = format::resolve_timezone_defaults(
        &initial.system_timezone,
        initial.clock_sync_system_tz,
        &initial.clock_timezone,
        &initial.available_timezones,
    );
    let all_zones = Rc::new(resolved.available_zones);

    let widgets = layout::build_card_layout(runtime.read_only_mode, resolved.sync_system_tz, loc);

    let tz_status_lbl = attach_dual_timezone_section(
        runtime,
        &widgets.card,
        &widgets.body,
        &widgets.mode_badge,
        &resolved.system_tz,
        resolved.sync_system_tz,
        &resolved.clock_tz,
        all_zones,
        loc,
    );

    let ntp_state = Rc::new(wiring::NtpWiringState::new());
    wiring::spawn_identity_probe(runtime, coord, &widgets, &ntp_state, loc);
    wiring::wire_ntp_switch(runtime, coord, &widgets, &tz_status_lbl, &ntp_state, loc);
    wiring::wire_hostname_controls(runtime, coord, &widgets, &tz_status_lbl, loc);

    widgets.card
}
