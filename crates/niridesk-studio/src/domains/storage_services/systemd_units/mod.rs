//! Domain 7 Submodule — User & System systemd Service Control Center & Boot Speed Profiler
//! (`"services"` sub-tab).
//!
//! - **What this module owns**: Thin re-export facade joining:
//!   1. `inspector_and_badges`: formatting helpers, `enablement_badge_spec`, and unit inspector
//!      popover (`build_unit_inspector_button`) shared with sibling `timers_panel.rs`.
//!   2. `units_card`: `"services-systemd"` card shell, scope toggle, search debounce & hydration.
//!   3. `unit_rows`: row rendering, runtime/enablement action buttons, toasts & confirm copy.
//!   4. `boot_profile`: `"services-boot-profile"` phase breakdown & top-10 blame profiler.
//! - **Does NOT own**: systemd `.timer` scheduling UI (`timers_panel.rs`), live `journalctl` viewer
//!   (`journal_logs.rs`), or Polkit command execution (`niridesk_sys::systemd_ctrl`).
//! - **Fault-isolation & safety boundaries**: Critical core system services block `stop`/`disable`
//!   and session-fatal services block `restart`; system-level mutations require `confirm_destructive`
//!   + Polkit authorization and honor `runtime.read_only_mode`.

mod boot_profile;
mod inspector_and_badges;
mod unit_rows;
mod units_card;
#[cfg(test)]
mod tests;

pub(super) use boot_profile::build_boot_profile_card;
pub(super) use inspector_and_badges::{build_unit_inspector_button, enablement_badge_spec};
pub(super) use units_card::build_systemd_units_card;
