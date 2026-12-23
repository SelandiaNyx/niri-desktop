//! Domain 5 Sub-tab 1 (`"network"`) — Wi-Fi, Active Interfaces, 5-Tier DNS Presets (`"net-wifi"`)
//! and Saved NetworkManager Profiles (`"net-profiles"`).
//!
//! - **Owns**:
//!   1. Card `"net-wifi"` (`wifi_card.rs` + `wifi_actions.rs` + `list_builders.rs`).
//!   2. Card `"net-profiles"` (`saved_profiles.rs`).
//!   3. Shared pure formatters and NM state fetch helper (`helpers.rs`).
//! - **Does NOT own**: WireGuard/VPN tunnels, system proxy, or `/etc/hosts` (`vpn_proxy_hosts/`),
//!   Bluetooth (`bluetooth_devices.rs`), or remote services (`remote_services.rs`).
//! - **Fault-isolation & safety boundaries**: Never blocks the GTK main thread; gracefully degrades
//!   when `NetworkManager` or `nmcli` is absent; disables all mutating controls in `read_only_mode`.

mod helpers;
mod list_builders;
mod saved_profiles;
mod wifi_actions;
mod wifi_card;

pub(in crate::domains::network_remote) use self::helpers::connection_type_label;
#[cfg(test)]
pub(in crate::domains::network_remote) use self::helpers::{
    dns_preset_button_label, dns_preset_tooltip, format_profiles_count_badge,
    iface_label_prefixes, interface_kind_label, security_badge_str,
};
pub(in crate::domains::network_remote) use self::saved_profiles::build_saved_profiles_card;
pub(in crate::domains::network_remote) use self::wifi_card::build_wifi_and_interfaces_card;
