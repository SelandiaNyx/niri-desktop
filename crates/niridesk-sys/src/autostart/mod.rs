//! Freedesktop XDG Autostart manager and safe Polkit/terminal maintenance helpers.
//!
//! - **What this module owns**:
//!   - [`desktop_entries`]: merged XDG autostart scanner (`/etc/xdg/autostart` +
//!     `$XDG_CONFIG_HOME/autostart`) and transactional per-app enable/disable with strict
//!     `desktop_id` validation.
//!   - [`system_controls`]: dynamic Arch host firewall toggle (`ufw` / `firewalld`) and
//!     allowlisted container daemon control via Polkit, plus safe interactive terminal command
//!     builders (`pacman -Rn`, `paccache -rk2` / `pacman -Sc`).
//! - **Explicitly does NOT own**: Package database querying or general systemd unit governance.

mod desktop_entries;
mod system_controls;

#[cfg(test)]
mod tests;

pub use desktop_entries::{
    AutostartEntry, default_system_autostart_dir, default_user_autostart_dir,
    scan_autostart_entries, scan_autostart_entries_for_locale,
    scan_autostart_entries_for_locale_in, scan_autostart_entries_in, set_app_autostart,
    set_app_autostart_in, validate_desktop_id,
};
pub use system_controls::{
    ALLOWED_CONTAINER_RUNTIME_UNITS, HostFirewallBackend, build_host_firewall_toggle_command,
    build_terminal_cache_clean_command, build_terminal_orphan_cleanup_command,
    control_container_runtime_via_polkit, detect_installed_host_firewall,
    probe_podman_socket_active, toggle_host_firewall_via_polkit,
};
#[cfg(test)]
use system_controls::build_terminal_cache_clean_command_with;
