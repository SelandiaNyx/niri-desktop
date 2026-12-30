//! Systemd unit/journald queries, passive mount metadata, reviewed media actions, symlink-safe user
//! caches, read-only Arch Linux `pacman` inventory, and container/security probes facade.
//!
//! System cleanup is scoped to the root filesystem, independently of personal data.
//! - `systemd_journal`: `SystemdUnitAction`, `SystemdServiceInfo`, user-unit control,
//!   ANSI-sanitizing `journalctl -o json` parser and query helper.
//! - `storage_drives`: passive mountinfo and sysfs inventory. Capacity and
//!   UDisks2 actions require separate, non-serialized device receipts.
//! - `user_caches`: explicit, one-shot XDG thumbnail and home trash reviews.
//! - `packages_and_virt`: pacman local DB parser, optional tool detection, local inventory, container/virt & remote/security probes.
//! - `tests`: unit tests migrated verbatim from the former `storage_and_packages.rs` monolith.
//!
//! Path-based removable drive actions are deliberately unavailable.

mod packages_and_virt;
mod storage_drives;
pub mod system_cleanup;
mod systemd_journal;
mod user_caches;
#[cfg(test)]
mod tests;

pub(crate) use packages_and_virt::check_updates;
pub use packages_and_virt::{
    ArchPackageReport, RepositoryUpdateStatus, ContainerVirtReport, InstalledPackageInfo, OptionalToolInfo,
    RemoteSecurityReport, detect_optional_tools, parse_pacman_desc_entry, parse_ufw_conf_enabled, probe_arch_packages,
    probe_containers_and_virt, probe_remote_and_security,
};
pub use storage_drives::{
    CapacityQuery, MediaAction, RemovableDriveInfo, RemovableQuery, RemovableReview, StorageIssue,
    StorageOverview, probe_storage_overview, unescape_proc_mounts_field,
};
pub use systemd_journal::{
    JournalLogEntry, JournalLogFilter, SystemdServiceInfo, SystemdUnitAction,
    control_systemd_user_unit, list_systemd_services, parse_journalctl_json_lines,
    query_journalctl_logs, sanitize_journal_message, systemctl_is_active,
};
pub use user_caches::{
    SafeCacheTarget, CleanupIssue, CleanupReview, CleanupSummary, CleanupResult, TrashCandidate,
};
