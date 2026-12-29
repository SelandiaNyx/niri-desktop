//! Restore the reviewed bytes of an existing managed file. Both directions
//! must pass the system target policy, and the current file must still match
//! the approved baseline. No generic snapper undochange, deletion or copy.
//! Reuse the editor's atomic backup, Polkit, readback and one-step undo.

use crate::passkey::is_bidi_or_format_char;
use crate::system_ops::{ConfigDocument, ConfigFilesManager, generate_unified_diff};
use niridesk_config::{SystemTarget, privacy};

use super::{SnapperFileChange, SnapperSnapshotRow, SnapshotIssue, btrfs, probe};
use SnapshotIssue::*;

pub(super) fn target(path: &str) -> Option<SystemTarget> {
    // Expand this list deliberately. Adding a system editor elsewhere must
    // not turn an arbitrary future file into a recovery target.
    [
        SystemTarget::Hosts,
        SystemTarget::ZramDropin,
        SystemTarget::VirtualMemory,
        SystemTarget::HugePages,
        SystemTarget::ModulesLoad,
        SystemTarget::Blacklist,
    ]
    .into_iter()
    .find(|item| item.path() == path)
}

fn inspect_text(text: &str) -> Result<(), SnapshotIssue> {
    if privacy::has_private_fields(text) {
        return Err(Private);
    }
    if text.lines().count() > 2000
        || text.lines().any(|l| l.len() > 2048)
        || text.chars().any(|c| {
            is_bidi_or_format_char(c) || (c.is_control() && !matches!(c, '\t' | '\n' | '\r'))
        })
    {
        return Err(Protected);
    }
    Ok(())
}

pub(super) fn review(
    item: SystemTarget,
    before: &str,
    after: &str,
) -> Result<String, SnapshotIssue> {
    inspect_text(before)?;
    inspect_text(after)?;
    // The text diff normalizes line endings. Do not approve a format
    // conversion that would be invisible in the review dialog.
    let compatible_endings = (!before.contains('\r') && !after.contains('\r'))
        || [before, after]
            .iter()
            .all(|v| v.contains("\r\n") && !v.replace("\r\n", "").contains(['\r', '\n']));
    if before == after || !compatible_endings {
        return Err(Protected);
    }
    item.validate(Some(before), Some(after))
        .map_err(|_| Protected)?;
    item.validate(Some(after), Some(before))
        .map_err(|_| Protected)?;
    let diff = generate_unified_diff(before, after, item.path().trim_start_matches('/'));
    if diff.is_empty() || diff.len() > 24 * 1024 {
        return Err(Protected);
    }
    Ok(diff)
}

/// Prepared data is opaque, never derived from the GTK label or serialized.
pub struct SnapshotRestore {
    snapshot: SnapperSnapshotRow,
    file: SnapperFileChange,
    item: SystemTarget,
    source: btrfs::Evidence,
    document: ConfigDocument,
    diff: String,
}

pub async fn prepare_snapshot_restore(
    snapshot: &SnapperSnapshotRow,
    file: &SnapperFileChange,
) -> Result<SnapshotRestore, SnapshotIssue> {
    let item = target(&file.path).ok_or(Protected)?;
    probe::verify(snapshot, file).await?;
    let source = btrfs::inspect(snapshot, item)?;
    let proposed = std::str::from_utf8(source.source()).map_err(|_| Protected)?;
    let manager = ConfigFilesManager::from_default_paths();
    let document = manager.open_document(item.id())?;
    if !document.exists()
        || document.entry().read_only
        || !document.entry().requires_polkit
        || document.entry().path.as_os_str() != item.path()
        || document.text().as_bytes() != source.live()
    {
        return Err(Changed);
    }
    let diff = review(item, document.text(), proposed)?;
    manager.validate_document(&document, proposed).await?;
    Ok(SnapshotRestore {
        snapshot: snapshot.clone(),
        file: file.clone(),
        item,
        source,
        document,
        diff,
    })
}

impl SnapshotRestore {
    pub fn snapshot(&self) -> &SnapperSnapshotRow {
        &self.snapshot
    }
    pub fn diff(&self) -> &str {
        &self.diff
    }
    pub fn path(&self) -> &str {
        self.item.path()
    }
    pub async fn apply(self) -> Result<SnapshotUndo, SnapshotIssue> {
        probe::verify(&self.snapshot, &self.file).await?;
        let current = btrfs::inspect(&self.snapshot, self.item)?;
        if current != self.source {
            return Err(Changed);
        }
        let proposed = std::str::from_utf8(self.source.source()).map_err(|_| Protected)?;
        let after = ConfigFilesManager::from_default_paths()
            .save_document(&self.document, proposed)
            .await?;
        if after.text() != proposed || after.undo_text() != Some(Some(self.document.text())) {
            return Err(Changed);
        }
        Ok(SnapshotUndo {
            item: self.item,
            document: after,
        })
    }
}

/// Only the verified inverse just returned by the configuration transaction
/// is eligible. The same receipt is available via the raw editor after a
/// restart. Once saved, restoring the live file never needs snapperd again.
#[derive(Clone)]
pub struct SnapshotUndo {
    item: SystemTarget,
    document: ConfigDocument,
}
impl SnapshotUndo {
    pub fn path(&self) -> &str {
        self.item.path()
    }

    pub async fn preview(&self) -> Result<String, SnapshotIssue> {
        let before = self.document.undo_text().flatten().ok_or(Changed)?;
        let diff = review(self.item, self.document.text(), before)?;
        ConfigFilesManager::from_default_paths()
            .validate_undo_document(&self.document)
            .await?;
        Ok(diff)
    }
    pub async fn apply(&self) -> Result<(), SnapshotIssue> {
        let before = self.document.undo_text().flatten().ok_or(Changed)?;
        let after = ConfigFilesManager::from_default_paths()
            .undo_document(&self.document)
            .await?;
        if !after.exists() || after.text() != before {
            return Err(Changed);
        }
        Ok(())
    }
}
