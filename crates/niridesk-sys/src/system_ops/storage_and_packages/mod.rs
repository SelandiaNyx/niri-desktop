//! Systemd unit/journald queries, `/proc/mounts` + UDisks2 removable drives, symlink-safe user
//! caches, read-only Arch Linux `pacman` inventory, and container/security probes facade.
//!
//! Decomposed into five cohesive leaf modules:
//! - `systemd_journal`: `SystemdUnitAction`, `SystemdServiceInfo`, user-unit control,
//!   ANSI-sanitizing `journalctl -o json` parser and query helper.
//! - `storage_drives`: `RemovableDriveInfo`, `StorageOverview`, `/proc/mounts` unescaping,
//!   UDisks2 + sysfs removable drive enumeration, and mount/unmount safety guards.
//! - `user_caches`: symlink-refusing `~/.cache/thumbnails` and Trash inspection/cleanup.
//! - `packages_and_virt`: pacman local DB parser, optional tool detection, safe terminal install
//!   / uninstall argv builders (`-S --needed` / `-Rn`), container/virt & remote/security probes.
//! - `tests`: unit tests migrated verbatim from the former `storage_and_packages.rs` monolith.
//!
//! - **Backward compatibility**: Re-exports every public symbol from `system_ops::*`.

mod packages_and_virt;
mod storage_drives;
mod systemd_journal;
mod user_caches;
#[cfg(test)]
mod tests;

pub use packages_and_virt::{
    ArchPackageReport, ContainerVirtReport, InstalledPackageInfo, OptionalToolInfo,
    RemoteSecurityReport, build_terminal_install_command, build_terminal_uninstall_command,
    detect_optional_tools, parse_pacman_desc_entry, parse_ufw_conf_enabled, probe_arch_packages,
    probe_containers_and_virt, probe_remote_and_security,
};
pub use storage_drives::{
    RemovableDriveInfo, StorageOverview, collect_udisks2_removable, probe_storage_overview,
    udisks2_mount_removable, udisks2_unmount_removable, unescape_proc_mounts_field,
};
pub use systemd_journal::{
    JournalLogEntry, JournalLogFilter, SystemdServiceInfo, SystemdUnitAction,
    control_systemd_user_unit, list_systemd_services, parse_journalctl_json_lines,
    query_journalctl_logs, sanitize_journal_message, systemctl_is_active,
};
pub use user_caches::{
    SafeCacheTarget, UserCacheInspection, clean_specific_cache_dir, clean_user_cache,
    inspect_user_caches,
};
