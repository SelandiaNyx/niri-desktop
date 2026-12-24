//! Card `"kernel-tunables"`: THP (`madvise`/`always`/`never`), VM/gaming `sysctl` presets,
//! and `/etc/pacman.conf` Polkit controls.
//!
//! # Responsibilities
//! - `widgets`: builds the 3-row hairline card and exposes `WeakTunablesWidgets` so zero strong
//!   GTK handles are captured across async probes, dialogs, or sibling sync hooks.
//! - `actions_wire`: wires `op_busy`-guarded Polkit mutations, weak pill/spin sync, and
//!   `connect_destroy` hook cleanup.
//!
//! # Safety & Invariants
//! - All mutating handlers verify `!read_only_mode && !op_busy`.
//! - `clamp_parallel_downloads` guards non-finite spin values cleanly into `1..=32`.

mod actions_wire;
mod widgets;

#[cfg(test)]
mod tests;

use niridesk_ipc::UiLocale;

use super::super::ConfigsAuditHooks;
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

pub(super) fn clamp_parallel_downloads(raw: f64) -> u32 {
    if raw.is_finite() {
        (raw.round() as i64).clamp(1, 32) as u32
    } else {
        5
    }
}

pub(in crate::domains::configs_audit) fn build_kernel_tunables_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let (tune_card, widgets) = widgets::build_tunables_widgets(runtime, loc);
    actions_wire::wire_tunables_actions(&tune_card, widgets, runtime, coord, hooks, loc);
    tune_card
}
