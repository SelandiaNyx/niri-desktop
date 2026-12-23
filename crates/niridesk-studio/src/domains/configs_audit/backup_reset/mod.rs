//! Domain 10 Sub-Tab 4 (`"backup"`) — KDL Config Snapshots, Transactional Factory Defaults
//! (`"kdl-snapshots"`), Local Config Backup Archive Inspector (`"config-backups-history"`), and
//! Portable Machine Migration Bundle (`"configs-portable-bundle"`).
//!
//! Coordinates `snapshots_card`, `factory_reset`, `config_backups`, and `portable_bundle`.

mod config_backups;
mod factory_reset;
mod portable_bundle;
mod snapshots_card;

#[cfg(test)]
mod tests;

pub(in crate::domains::configs_audit) use config_backups::build_config_backups_card;
pub(in crate::domains::configs_audit) use portable_bundle::build_portable_bundle_card;
pub(in crate::domains::configs_audit) use snapshots_card::build_snapshots_and_factory_card;
#[cfg(test)]
pub(in crate::domains::configs_audit) use snapshots_card::localize_snapshot_title;
