//! Explicit Snapper inspection and single managed-file recovery. Never feed
//! display strings to undochange or run a cleanup policy without a precise
//! target list. The configuration transaction handles backups, Polkit,
//! verification and inverse publication. Crash records are independent,
//! confirmed one at a time, and never queried by PID alone.

mod btrfs;
mod crash;
mod create;
mod managed;
mod probe;
mod restore;
pub mod snapper_policy;
#[cfg(test)]
mod tests;

use crate::system_ops::SystemOpsError;
pub use crash::{
    CoredumpEntry, CoredumpError, CoredumpInventory, remove_coredump, scan_coredump_dir,
};
pub use create::create_snapper_snapshot_via_polkit;
pub(crate) use create::create_upgrade_snapshot;
pub use managed::{ManagedSnapshotCheck, check_managed_snapshot_files};
pub(crate) use probe::discover_upgrade_root;
#[cfg(test)]
pub(crate) use probe::upgrade_configs;
pub use probe::{probe_snapper_inventory, query_snapper_diff};
pub use restore::{SnapshotRestore, SnapshotUndo, prepare_snapshot_restore};

/// Passive preflight for managed-file recovery and crash dump removal.
/// Snapper creation has its own authorization path. Run this on a worker.
pub fn snapshot_helper_available() -> bool {
    crate::polkit::config_helper_available()
}

#[derive(Debug)]
pub enum SnapshotIssue {
    Missing,
    InvalidDescription,
    Cancelled,
    AuthFailed,
    CreateUnconfirmed,
    Unavailable,
    ListUnavailable,
    InvalidReport,
    TimedOut,
    Changed,
    Protected,
    UnverifiedSource,
    Private,
    Config(SystemOpsError),
}

impl From<SystemOpsError> for SnapshotIssue {
    fn from(value: SystemOpsError) -> Self {
        Self::Config(value)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SnapperConfig {
    name: String,
    subvolume: String,
}

// Use the identical component for discovery, selection, authorization
// and readback. A trimmed name can identify a different configuration.
pub(crate) fn is_safe_snapper_config_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('-')
        && !name.starts_with('.')
        && !name.ends_with('.')
        && !name.contains("..")
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

impl SnapperConfig {
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn can_create(&self) -> bool {
        crate::deep_kernel::build_snapper_create_polkit_args(&self.name, "snapshot").is_ok()
    }
    pub fn accepts_description(&self, description: &str) -> bool {
        description.trim() == description
            && !niridesk_config::privacy::has_private_fields(description)
            && crate::deep_kernel::build_snapper_create_polkit_args(&self.name, description).is_ok()
    }
    pub fn subvolume(&self) -> &str {
        &self.subvolume
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SnapperSnapshotRow {
    config: SnapperConfig,
    id: u32,
    kind: String,
    date: String,
    description: String,
    writable: bool,
    identity: String,
    description_key: String,
    request: Option<String>,
}

impl SnapperSnapshotRow {
    pub fn config(&self) -> &SnapperConfig {
        &self.config
    }
    pub fn id(&self) -> u32 {
        self.id
    }
    pub fn kind(&self) -> &str {
        &self.kind
    }
    pub fn date(&self) -> &str {
        &self.date
    }
    pub fn description(&self) -> &str {
        &self.description
    }
}

#[derive(Default, Debug)]
pub struct SnapperInventory {
    pub configs: Vec<SnapperConfig>,
    pub selected: Option<SnapperConfig>,
    pub snapshots: Vec<SnapperSnapshotRow>,
    pub issue: Option<SnapshotIssue>,
}

/// The exact machine pathname is private. Display sanitization on the GTK
/// side cannot change the candidate checked at preparation and at commit.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct SnapperFileChange {
    source: ChangeSource,
    path: String,
}
#[derive(Debug, Clone, Eq, PartialEq)]
enum ChangeSource {
    Listed(String),
    Direct(Box<btrfs::Receipt>),
}

impl SnapperFileChange {
    pub fn path(&self) -> &str {
        &self.path
    }
    /// Only Snapper can report flags. An explicit file check has no CLI flags.
    pub fn flags(&self) -> &str {
        match &self.source {
            ChangeSource::Listed(flags) => flags,
            ChangeSource::Direct(_) => "",
        }
    }
    pub fn directly_checked(&self) -> bool {
        matches!(self.source, ChangeSource::Direct(_))
    }
    pub fn managed_content(&self) -> bool {
        (self.directly_checked() || self.flags() == "c.....")
            && restore::target(&self.path).is_some()
    }
}
