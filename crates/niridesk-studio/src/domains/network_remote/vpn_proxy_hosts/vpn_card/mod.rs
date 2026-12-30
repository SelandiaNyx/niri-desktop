//! net-vpn shares one checked profile transaction and undo with net-profiles.
//! Kernel interface rows are independent. A failed probe of either source
//! must never erase the other or imply there are no tunnels.

mod helpers;
#[cfg(test)]
mod tests;
mod wg_section;

pub(in crate::domains::network_remote) use helpers::{
    count_active_vpn_tunnels, format_vpn_active_badge,
};
pub(in crate::domains::network_remote) use wg_section::render_wireguard_interfaces;

use super::super::{NetSyncHooks, wifi_interfaces::saved_profiles};
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;
use niridesk_ipc::UiLocale;

pub(in crate::domains::network_remote) fn build_vpn_wireguard_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    sync_hooks: &NetSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    saved_profiles::build(runtime, coord, sync_hooks, loc, true)
}
