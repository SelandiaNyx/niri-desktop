//! Network interface, IP/gateway/DNS inspector, NetworkManager quick DNS preset switcher,
//! and allowlisted remote service (`sshd.service`, `tailscaled.service`, user `xdg-desktop-portal`)
//! governance for universal `x86_64` Arch Linux hosts.
//!
//! # Submodules
//! - [`probe_and_parse`]: NetworkManager D-Bus / sysfs fallback probing, bounded `/etc/resolv.conf`
//!   reads, and `nmcli device show` parsing (including `IP6.DNS`).
//! - [`dns_and_remote`]: dual-stack & IPv6-only DNS preset matching (leak-aware), `nmcli` arg
//!   validation and NetworkManager settings.
//! - [`remote`]: package-bound SSH and Tailscale transactions, read-only portal state.

mod dns_and_remote;
mod probe_and_parse;
mod remote;

#[cfg(test)]
mod tests;

use serde::{Deserialize, Serialize};

pub use dns_and_remote::{
    build_nmcli_dns_modify_args, detect_matching_dns_preset,
};
pub use niridesk_config::services::requires_remote_review;
pub use probe_and_parse::{
    parse_nmcli_device_show, parse_resolv_conf_nameservers, primary_active_nm_connection,
    probe_network_interfaces, select_display_interfaces,
};
pub(crate) use remote::RemoteGate;
pub(crate) use remote::{can_edit_dns_locally, can_manage_peripherals};
pub use remote::{RemoteChange, RemoteField, RemoteIssue, RemotePanel, RemoteStatus, RemoteValue};

/// Strictly allowlisted system remote-access units controllable via Polkit.
pub const ALLOWED_REMOTE_SERVICE_UNITS: &[&str] = &["sshd.service", "tailscaled.service"];

/// Summary of a detected network interface, IPv4/IPv6 addresses, gateway, and active DNS resolvers.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkInterfaceSummary {
    pub device: String,
    pub kind: String,
    pub state: String,
    pub connection: String,
    pub ipv4_addrs: Vec<String>,
    pub ipv6_addrs: Vec<String>,
    pub gateway: Option<String>,
    pub dns_servers: Vec<String>,
    pub mac: Option<String>,
}

/// Curated DNS resolver presets for one-click NetworkManager connection switching.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DnsPreset {
    AutomaticDhcp,
    Cloudflare,
    Quad9,
    Google,
    AliDns,
}

impl DnsPreset {
    pub const ALL: [Self; 5] = [
        Self::AutomaticDhcp,
        Self::Cloudflare,
        Self::Quad9,
        Self::Google,
        Self::AliDns,
    ];

    /// Return the static IPv4 DNS servers for this preset (`[]` restores DHCP automatic DNS).
    pub const fn ipv4_servers(&self) -> &'static [&'static str] {
        match self {
            Self::AutomaticDhcp => &[],
            Self::Cloudflare => &["1.1.1.1", "1.0.0.1"],
            Self::Quad9 => &["9.9.9.9", "149.112.112.112"],
            Self::Google => &["8.8.8.8", "8.8.4.4"],
            Self::AliDns => &["223.5.5.5", "223.6.6.6"],
        }
    }

    /// Return the static IPv6 DNS servers paired with this preset (`[]` restores automatic DNS).
    /// Setting both `ipv4.dns`/`ipv6.dns` prevents ISP IPv6 DNS leaks on dual-stack hosts.
    pub const fn ipv6_servers(&self) -> &'static [&'static str] {
        match self {
            Self::AutomaticDhcp => &[],
            Self::Cloudflare => &["2606:4700:4700::1111", "2606:4700:4700::1001"],
            Self::Quad9 => &["2620:fe::fe", "2620:fe::9"],
            Self::Google => &["2001:4860:4860::8888", "2001:4860:4860::8844"],
            Self::AliDns => &["2400:3200::1", "2400:3200:baba::1"],
        }
    }
}

/// Strictly allowlisted system remote-access services controllable via Polkit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteServiceKind {
    Sshd,
    Tailscaled,
}

impl RemoteServiceKind {
    pub const ALL: [Self; 2] = [Self::Sshd, Self::Tailscaled];

    pub const fn package(self) -> &'static str {
        match self {
            Self::Sshd => "openssh",
            Self::Tailscaled => "tailscale",
        }
    }

    /// Return the canonical systemd unit name for this remote service.
    pub const fn unit_name(&self) -> &'static str {
        match self {
            Self::Sshd => "sshd.service",
            Self::Tailscaled => "tailscaled.service",
        }
    }
}
