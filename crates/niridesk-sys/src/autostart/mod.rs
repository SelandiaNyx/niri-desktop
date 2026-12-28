//! XDG autostart discovery, per-application transactions and conflict-aware undo.
//! Service controls are re-exported only for callers of the historical public path.
//! Package mutation has its own review API under app_store_and_netsec::repo_upgrade.

mod desktop_entries;

#[cfg(test)]
mod tests;

pub use crate::app_store_and_netsec::host_controls::{
    ALLOWED_CONTAINER_RUNTIME_UNITS, HostFirewallBackend, build_host_firewall_toggle_command,
    control_container_runtime_via_polkit, detect_installed_host_firewall,
    probe_podman_socket_active, toggle_host_firewall_via_polkit,
};
pub use desktop_entries::{
    AutostartEntry, AutostartRestriction, default_system_autostart_dir, default_user_autostart_dir,
    scan_autostart_entries, scan_autostart_entries_for_locale,
    scan_autostart_entries_for_locale_in, scan_autostart_entries_in, set_app_autostart,
    set_app_autostart_in, undo_app_autostart, undo_app_autostart_in, validate_desktop_id,
};
