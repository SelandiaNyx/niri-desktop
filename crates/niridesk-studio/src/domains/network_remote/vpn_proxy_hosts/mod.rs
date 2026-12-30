//! Domain 5 Sub-tab 2 (`"vpn-proxy-hosts"`) — WireGuard/VPN Tunnels (`"net-vpn"`),
//! Isolated System Proxy (`"net-proxy"`), and Visual `/etc/hosts` Custom Entries (`"net-hosts"`).
//!
//! - **Owns**:
//!   1. Card `"net-vpn"` (`vpn_card.rs`).
//!   2. Card `"net-proxy"` (`proxy_card.rs`).
//!   3. Card `"net-hosts"` (`hosts_card.rs` + `hosts_actions.rs`).
//! - **Does NOT own**: Wi-Fi / DNS presets (`wifi_interfaces/`), Bluetooth (`bluetooth_devices/`),
//!   or SSH/Tailscale/Portal (`remote_services.rs`).
//! - **Fault-isolation & safety boundaries**: Never mutates sibling `environment.d` files or
//!   non-marker `/etc/hosts` lines; never triggers `pkexec` or writes configs in `read_only_mode`.

mod hosts_actions;
mod hosts_card;
mod proxy_card;
pub(super) mod vpn_card;

pub(in crate::domains::network_remote) use self::hosts_card::build_hosts_card;
#[cfg(test)]
pub(in crate::domains::network_remote) use self::hosts_card::format_hosts_count_badges;
pub(in crate::domains::network_remote) use self::proxy_card::build_proxy_card;
pub(in crate::domains::network_remote) use self::vpn_card::build_vpn_wireguard_card;
#[cfg(test)]
pub(in crate::domains::network_remote) use self::vpn_card::{
    count_active_vpn_tunnels, format_vpn_active_badge,
};
