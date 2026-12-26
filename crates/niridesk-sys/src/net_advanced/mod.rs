//! Advanced NetworkManager saved profiles, WireGuard/VPN inspection, isolated user-session
//! proxy drop-in governance (`~/.config/environment.d/60-niridesk-proxy.conf`), and lossless
//! `/etc/hosts` custom entry management via `# BEGIN NIRIDESK HOSTS` .. `# END NIRIDESK HOSTS`.
//!
//! - **Submodule layout**:
//!   - `nm_and_wg`: `NmSavedConnection` helpers/D-Bus wrappers and WireGuard dump/sysfs probes.
//!   - `proxy`: Isolated `$XDG_CONFIG_HOME/environment.d/60-niridesk-proxy.conf` validator & writer.
//!   - `hosts`: Lossless `# BEGIN NIRIDESK HOSTS` .. `# END NIRIDESK HOSTS` `/etc/hosts` patcher & Polkit apply.
//! - **Does NOT own**: Basic Wi-Fi scan/connect or Bluetooth D-Bus (`dbus_services.rs`),
//!   5-tier DNS preset / SSH / Tailscale / Portal controls (`net_control/`), or GTK UI widgets.
//! - **Fault-isolation & universal Arch rules**: Never hardcodes interface names, usernames, or
//!   paths; never runs `pkexec` or writes `/etc` during read-only probes or unit tests.

mod hosts;
mod nm_and_wg;
mod proxy;

#[cfg(test)]
mod tests;

use std::time::Duration;

/// Relative drop-in path under `$XDG_CONFIG_HOME` for isolated user-session proxy settings.
pub const PROXY_DROPIN_REL_PATH: &str = "environment.d/60-niridesk-proxy.conf";

/// Canonical system hosts file path.
pub const ETC_HOSTS_PATH: &str = "/etc/hosts";

/// Opening delimiter for Studio-managed custom `/etc/hosts` mappings.
pub const HOSTS_BEGIN_MARKER: &str = "# BEGIN NIRIDESK HOSTS";

/// Closing delimiter for Studio-managed custom `/etc/hosts` mappings.
pub const HOSTS_END_MARKER: &str = "# END NIRIDESK HOSTS";

pub(super) const WG_PROBE_TIMEOUT: Duration = Duration::from_secs(3);
pub(super) const PROXY_ALLOWED_SCHEMES: &[&str] =
    &["http", "https", "socks4", "socks4a", "socks5", "socks5h"];

/// Match the canonical 17 invisible Unicode Bidi/ZWSP/BOM format characters.
pub(super) const fn is_bidi_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Reject empty, slash-bearing, whitespace, or control-character interface names.
pub(super) fn is_valid_wg_iface(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 15
        && !name.starts_with('-')
        && !name
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '/' || is_bidi_format_char(c))
}

pub use hosts::{
    CustomHostEntry, HostsEntriesSnapshot, apply_etc_hosts_entries_via_polkit,
    build_hosts_polkit_args, count_external_hosts_entries, parse_hostnames_input,
    parse_niridesk_hosts_block, patch_etc_hosts_block, probe_etc_hosts_entries,
    probe_etc_hosts_entries_at, validate_custom_host_entry, validate_hosts_hostname,
    validate_hosts_ip,
};
pub use nm_and_wg::{
    NmSavedConnection, WireGuardInterfaceInfo, WireGuardPeerInfo, build_nmcli_autoconnect_args,
    build_nmcli_connection_toggle_args, build_nmcli_delete_args, delete_nm_saved_connection,
    merge_wireguard_probes, parse_nmcli_connections, parse_wg_show_dump, probe_nm_saved_connections,
    probe_wireguard_interfaces, probe_wireguard_sysfs_in, set_nm_connection_active,
    set_nm_connection_autoconnect, validate_nm_profile_name, validate_nm_uuid,
};
pub use proxy::{
    SystemProxyConfig, apply_system_proxy_config, apply_system_proxy_config_at,
    default_proxy_dropin_path, parse_proxy_environment_d_conf, probe_system_proxy_config,
    probe_system_proxy_config_at, render_proxy_environment_d_conf, validate_no_proxy_list,
    validate_proxy_url, validate_system_proxy_config,
};
