//! Transactional /etc/hosts access. Only the dedicated NiriDesk block is
//! editable. Both preview and authorization validate the same bytes with
//! niridesk-config. No shell, install command, archive-to-file restore or
//! caller-supplied path is accepted by the write path.

use super::ETC_HOSTS_PATH;
use crate::system_ops::{
    ConfigDocument, ConfigFilesManager, SystemOpsError, generate_unified_diff,
};
use niridesk_config::hosts;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Arc;

const SPEC: &str = "etc.hosts";

/// Stable serialized form used by existing read-only clients.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomHostEntry {
    pub ip: String,
    pub hostnames: Vec<String>,
    pub comment: Option<String>,
}

impl From<hosts::Entry> for CustomHostEntry {
    fn from(row: hosts::Entry) -> Self {
        Self {
            ip: row.ip,
            hostnames: row.hostnames,
            comment: row.comment,
        }
    }
}
impl From<&CustomHostEntry> for hosts::Entry {
    fn from(row: &CustomHostEntry) -> Self {
        Self {
            ip: row.ip.clone(),
            hostnames: row.hostnames.clone(),
            comment: row.comment.clone(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostsEntriesSnapshot {
    pub custom_entries: Vec<CustomHostEntry>,
    pub system_entries_count: usize,
    pub hosts_file_exists: bool,
}

pub fn validate_hosts_ip(raw: &str) -> Result<String, SystemOpsError> {
    hosts::ip(raw).map_err(SystemOpsError::Validation)
}

pub fn validate_hosts_hostname(raw: &str) -> Result<String, SystemOpsError> {
    hosts::hostname(raw).map_err(SystemOpsError::Validation)
}

pub fn parse_hostnames_input(raw: &str) -> Result<Vec<String>, SystemOpsError> {
    hosts::hostnames(raw).map_err(SystemOpsError::Validation)
}

pub fn validate_custom_host_entry(
    entry: &CustomHostEntry,
) -> Result<CustomHostEntry, SystemOpsError> {
    hosts::Entry::from(entry)
        .validated()
        .map(Into::into)
        .map_err(SystemOpsError::Validation)
}

pub fn parse_niridesk_hosts_block(raw: &str) -> Result<Vec<CustomHostEntry>, SystemOpsError> {
    let snapshot = hosts::inspect(raw).map_err(SystemOpsError::Validation)?;
    Ok(snapshot.entries.into_iter().map(Into::into).collect())
}

/// Read-only diagnostic. When boundaries are invalid there is no safely
/// attributable block, so count every active line as unmanaged.
pub fn count_external_hosts_entries(raw: &str) -> usize {
    hosts::inspect(raw).map_or_else(
        |_| {
            raw.lines()
                .filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
                .count()
        },
        |s| s.external_count,
    )
}

pub fn patch_etc_hosts_block(
    existing: &str,
    entries: &[CustomHostEntry],
) -> Result<String, SystemOpsError> {
    let entries: Vec<_> = entries.iter().map(hosts::Entry::from).collect();
    hosts::patch(existing, &entries).map_err(SystemOpsError::Validation)
}

/// The explicit path is read-only and only used for probes and fixtures.
pub fn probe_etc_hosts_entries_at(path: &Path) -> Result<HostsEntriesSnapshot, SystemOpsError> {
    let raw = match crate::fs_safe::read_string_bounded_strict(path, hosts::MAX_BYTES, true) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(HostsEntriesSnapshot::default());
        }
        Err(err) => return Err(err.into()),
    };
    let snapshot = hosts::inspect(&raw).map_err(SystemOpsError::Validation)?;
    Ok(HostsEntriesSnapshot {
        custom_entries: snapshot.entries.into_iter().map(Into::into).collect(),
        system_entries_count: snapshot.external_count,
        hosts_file_exists: true,
    })
}

pub fn probe_etc_hosts_entries() -> Result<HostsEntriesSnapshot, SystemOpsError> {
    probe_etc_hosts_entries_at(Path::new(ETC_HOSTS_PATH))
}

/// The UI localizes categories, never raw resolver data or privileged errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostsError {
    Missing,
    ReadFailed,
    InvalidBlock,
    ProtectedName,
    InvalidAddress,
    InvalidName,
    InvalidComment,
    Duplicate,
    TooMany,
    NothingChanged,
    NoUndo,
    ReadOnly,
}

/// Bind every edit and undo to the snapshot the user actually reviewed.
#[derive(Clone)]
pub struct HostsConfig {
    document: ConfigDocument,
    snapshot: Arc<hosts::Snapshot>,
    entries: Arc<[CustomHostEntry]>,
    can_undo: bool,
}

pub struct HostsReview {
    original: ConfigDocument,
    target: String,
    undo: bool,
    diff: String,
}

impl HostsConfig {
    /// Synchronous and bounded. Run off the GTK main thread.
    pub fn open() -> Result<Self, HostsError> {
        let document = ConfigFilesManager::from_default_paths()
            .open_document(SPEC)
            .map_err(|_| HostsError::ReadFailed)?;
        Self::from_document(document)
    }

    fn from_document(document: ConfigDocument) -> Result<Self, HostsError> {
        if !document.exists() {
            return Err(HostsError::Missing);
        }
        let mut snapshot = hosts::inspect(document.text()).map_err(|_| HostsError::InvalidBlock)?;
        let entries = std::mem::take(&mut snapshot.entries)
            .into_iter()
            .map(Into::into)
            .collect();
        let can_undo = document.can_undo()
            && document.undo_text().flatten().is_some_and(|text| {
                text != document.text()
                    && hosts::validate_change(Some(document.text()), Some(text)).is_ok()
            });
        Ok(Self {
            document,
            snapshot: Arc::new(snapshot),
            entries,
            can_undo,
        })
    }

    pub fn entries(&self) -> &[CustomHostEntry] {
        &self.entries
    }
    pub fn external_count(&self) -> usize {
        self.snapshot.external_count
    }
    /// A readable snapshot with unusual ownership or mode is inspection-only.
    pub fn read_only(&self) -> bool {
        self.document.entry().read_only
    }

    pub fn can_undo(&self) -> bool {
        self.can_undo
    }
    pub fn protected(&self, entry: &CustomHostEntry) -> bool {
        self.snapshot.conflicts(&entry.into())
    }

    /// Parse the three fields together before staging any mutation.
    pub fn entry(
        &self,
        address: &str,
        names: &str,
        comment: &str,
    ) -> Result<CustomHostEntry, HostsError> {
        let row = hosts::Entry {
            ip: hosts::ip(address).map_err(|_| HostsError::InvalidAddress)?,
            hostnames: hosts::hostnames(names).map_err(|_| HostsError::InvalidName)?,
            comment: Some(comment.to_owned()),
        }
        .validated()
        .map_err(|_| HostsError::InvalidComment)?;
        if self.snapshot.conflicts(&row) {
            return Err(HostsError::ProtectedName);
        }
        Ok(row.into())
    }

    pub const MAX_ENTRIES: usize = hosts::MAX_ENTRIES;

    pub fn review(&self, entries: &[CustomHostEntry]) -> Result<HostsReview, HostsError> {
        if self.read_only() {
            return Err(HostsError::ReadOnly);
        }
        if entries.len() > Self::MAX_ENTRIES {
            return Err(HostsError::TooMany);
        }
        let entries: Vec<_> = entries.iter().map(hosts::Entry::from).collect();
        let next = hosts::patch(self.document.text(), &entries).map_err(|err| {
            if err == hosts::CONFLICT {
                HostsError::ProtectedName
            } else {
                HostsError::InvalidBlock
            }
        })?;
        self.prepare(false, next)
    }

    pub fn review_undo(&self) -> Result<HostsReview, HostsError> {
        if !self.can_undo {
            return Err(HostsError::NoUndo);
        }
        let previous = self
            .document
            .undo_text()
            .flatten()
            .ok_or(HostsError::NoUndo)?;
        self.prepare(true, previous.to_owned())
    }

    fn prepare(&self, undo: bool, target: String) -> Result<HostsReview, HostsError> {
        if target == self.document.text() {
            return Err(HostsError::NothingChanged);
        }
        let diff = generate_unified_diff(self.document.text(), &target, "etc/hosts");
        Ok(HostsReview {
            original: self.document.clone(),
            target,
            undo,
            diff,
        })
    }
}

impl HostsReview {
    pub fn diff(&self) -> &str {
        &self.diff
    }
    pub fn is_undo(&self) -> bool {
        self.undo
    }

    /// A successful program exit alone is insufficient. The manager must
    /// read back the reviewed contents from the same, still-present file.
    pub async fn apply(self) -> Result<HostsConfig, SystemOpsError> {
        let manager = ConfigFilesManager::from_default_paths();
        let result = if self.undo {
            manager.undo_document(&self.original).await
        } else {
            manager.save_document(&self.original, &self.target).await
        };
        let after = result?;
        if !after.exists() || after.text() != self.target {
            return Err(SystemOpsError::CommandFailed(
                "config-readback-failed".into(),
            ));
        }
        HostsConfig::from_document(after)
            .map_err(|_| SystemOpsError::CommandFailed("config-readback-failed".into()))
    }
}
