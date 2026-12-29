//! Services subtab and embedded package controls. Service and timer cards reuse the
//! same controller for local search, scope changes, review, status and guarded undo.
//! Only niridesk-sys resolves service identities and dispatches Polkit. The existing
//! boot profiler and journal viewer stay independent of service mutation failures.

mod actions;
mod boot_profile;
mod catalog;
mod copy;
mod inspector_and_badges;
#[cfg(test)]
mod tests;
mod unit_rows;
mod units_card;
#[cfg(test)]
mod widget_tests;

pub(super) use boot_profile::build_boot_profile_card;
pub(in crate::domains) use inspector_and_badges::build_unit_inspector_button;
pub(crate) use units_card::build_package_services;
pub(super) use units_card::{attach_timers, build_systemd_units_card};
