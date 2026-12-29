//! Offline mirror discovery and an isolated editor draft. The only production
//! roots are the static pacman paths. Opening a page never contacts mirrors,
//! launches package utilities, or creates a backup. The helper independently
//! validates every proposed byte, including a journaled undo.

use std::io::ErrorKind;
use std::path::Path;
use std::sync::Arc;

use crate::aur_onboarding::{MirrorRegionPreset, curated_mirror_region_presets};
use crate::fs_safe::transaction::Directory;
use crate::system_ops::{ConfigDocument, ConfigFilesManager, SystemOpsError};
use niridesk_config::{
    SystemTarget,
    pacman::{Layout, PackageSource, read_public},
};

pub use niridesk_config::pacman::MirrorIssue;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MirrorProbeStatus {
    Untested,
    Reachable,
    Timeout,
    Unreachable,
}

/// Stable row identities are assigned in file order. Duplicate addresses can
/// have different spacing or sit under different headers, so never key by URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchMirrorEntry {
    pub id: usize,
    pub url: String,
    pub enabled: bool,
    pub rtt_ms: Option<u64>,
    pub probe_status: MirrorProbeStatus,
}

fn rows(layout: &Layout) -> Vec<ArchMirrorEntry> {
    layout
        .servers()
        .iter()
        .enumerate()
        .map(|(id, s)| ArchMirrorEntry {
            id,
            url: s.url.clone(),
            enabled: s.enabled,
            rtt_ms: None,
            probe_status: MirrorProbeStatus::Untested,
        })
        .collect()
}

/// Small readiness report for Welcome and Home. Consumers must not mistake
/// an unused mirror list for an active configuration, even if it looks valid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchMirrorlistDocument {
    pub entries: Vec<ArchMirrorEntry>,
    pub repositories: Vec<String>,
    pub issue: Option<MirrorIssue>,
}
impl Default for ArchMirrorlistDocument {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            repositories: Vec::new(),
            issue: Some(MirrorIssue::Missing),
        }
    }
}

fn readiness(root: &Path, uid: u32, gid: u32) -> Result<ArchMirrorlistDocument, MirrorIssue> {
    use MirrorIssue::{Missing, UnsafeFile, UnsupportedList};
    let etc = Directory::open(root, uid).map_err(|_| UnsafeFile)?;
    let file = read_public(&etc, gid, SystemTarget::Mirrorlist).map_err(|e| {
        if e.kind() == ErrorKind::NotFound {
            Missing
        } else {
            UnsafeFile
        }
    })?;
    let source = PackageSource::mirrors(&etc, gid, &file)?;
    let layout = Layout::parse(std::str::from_utf8(&file.data).map_err(|_| UnsupportedList)?);
    Ok(ArchMirrorlistDocument {
        entries: rows(&layout),
        repositories: source.repositories().to_vec(),
        issue: layout.issue(),
    })
}

pub fn probe_pacman_mirrorlist() -> ArchMirrorlistDocument {
    readiness(Path::new("/etc"), 0, 0).unwrap_or_else(|e| ArchMirrorlistDocument {
        issue: Some(e),
        ..Default::default()
    })
}

struct Origin {
    manager: ConfigFilesManager,
    file: ConfigDocument,
    layout: Layout,
}

/// A private, reversible draft. GTK can select IDs, but cannot submit a URL,
/// filename or free-form arguments. Network probes only see committed rows.
#[derive(Clone)]
pub struct MirrorWorkspace {
    origin: Arc<Origin>,
    pub(super) entries: Vec<ArchMirrorEntry>,
}

fn stale() -> SystemOpsError {
    SystemOpsError::Io(ErrorKind::AlreadyExists.into())
}
fn denied() -> SystemOpsError {
    SystemOpsError::PermissionDenied("mirror-edit-blocked".into())
}

impl MirrorWorkspace {
    pub fn open() -> Result<Self, MirrorIssue> {
        Self::open_in(ConfigFilesManager::from_default_paths())
    }
    /// Supports the same scoped manager as the raw editor. Alternate
    /// roots cannot authorize a write or even perform a network check.
    pub fn open_in(manager: ConfigFilesManager) -> Result<Self, MirrorIssue> {
        let doc = manager
            .open_document(SystemTarget::Mirrorlist.id())
            .map_err(|_| MirrorIssue::UnsafeFile)?;
        Ok(Self::from_document(manager, doc))
    }
    fn from_document(manager: ConfigFilesManager, file: ConfigDocument) -> Self {
        let layout = Layout::parse(file.text());
        Self {
            entries: rows(&layout),
            origin: Arc::new(Origin {
                manager,
                file,
                layout,
            }),
        }
    }

    pub fn issue(&self) -> Option<MirrorIssue> {
        self.origin.file.mirror_source().err().or_else(|| {
            self.origin
                .file
                .entry()
                .read_only
                .then_some(MirrorIssue::UnsafeFile)
        })
    }
    pub fn repositories(&self) -> &[String] {
        self.origin
            .file
            .mirror_source()
            .map_or(&[], |s| s.repositories())
    }
    pub fn entries(&self) -> &[ArchMirrorEntry] {
        &self.entries
    }
    pub fn dirty(&self) -> bool {
        self.entries.iter().enumerate().any(|(i, row)| {
            self.origin.layout.servers()[i].enabled != row.enabled
                || row.id != i && !self.origin.layout.same_body(row.id, i)
        })
    }
    pub fn can_undo(&self) -> bool {
        self.issue().is_none()
            && !self.dirty()
            && matches!(self.origin.file.undo_text(), Some(Some(_)))
    }
    pub fn can_toggle(&self, pos: usize) -> bool {
        self.issue().is_none()
            && self.entries.get(pos).is_some_and(|row| {
                row.url.starts_with("https://")
                    && (!row.enabled
                        || self
                            .entries
                            .iter()
                            .any(|s| s.id != row.id && s.enabled && s.url.starts_with("https://")))
            })
    }
    pub fn toggle(&mut self, pos: usize) -> bool {
        if !self.can_toggle(pos) {
            return false;
        }
        let row = &mut self.entries[pos];
        row.enabled = !row.enabled;
        row.rtt_ms = None;
        row.probe_status = MirrorProbeStatus::Untested;
        true
    }
    pub fn can_swap(&self, a: usize, b: usize) -> bool {
        let slots = self.origin.layout.servers();
        self.issue().is_none()
            && a.abs_diff(b) == 1
            && slots
                .get(a)
                .zip(slots.get(b))
                .is_some_and(|(a, b)| a.https() && b.https() && a.block == b.block)
            && (self.entries[a].enabled != self.entries[b].enabled
                || !self
                    .origin
                    .layout
                    .same_body(self.entries[a].id, self.entries[b].id))
    }
    pub fn swap(&mut self, a: usize, b: usize) -> bool {
        if !self.can_swap(a, b) {
            return false;
        }
        self.entries.swap(a, b);
        true
    }

    // Every comment, blank line and unencrypted server is a permanent barrier.
    // Stable sorting keeps equal rows in their reviewed order. No de-duplication.
    fn sort_runs(&mut self, key: impl Fn(&ArchMirrorEntry) -> (u8, u64)) -> bool {
        if self.issue().is_some() {
            return false;
        }
        let mut changed = false;
        let slots = self.origin.layout.servers();
        for group in self
            .entries
            .chunk_by_mut(|a, b| slots[a.id].block == slots[b.id].block)
        {
            if !group.is_sorted_by_key(&key) {
                group.sort_by_key(&key);
                changed = true;
            }
        }
        changed
    }

    pub fn sort_tested(&mut self) -> bool {
        if !self.entries.iter().any(|r| r.enabled && r.rtt_ms.is_some()) {
            return false;
        }
        self.sort_runs(|r| match (r.enabled, r.probe_status, r.rtt_ms) {
            (true, MirrorProbeStatus::Reachable, Some(ms)) => (0, ms),
            _ => (1, 0),
        })
    }

    pub fn prefer(&mut self, preset: MirrorRegionPreset) -> bool {
        let Some(spec) = curated_mirror_region_presets()
            .iter()
            .find(|s| s.preset == preset)
        else {
            return false;
        };
        self.sort_runs(|r| {
            if r.enabled
                && let Some(pos) = spec.mirrors.iter().position(|m| m.url == r.url)
            {
                (0, pos as u64)
            } else {
                (1, 0)
            }
        })
    }

    pub fn installed(&self) -> bool {
        self.origin.file.entry().path == Path::new(SystemTarget::Mirrorlist.path())
    }

    pub(super) fn verify(&self) -> Result<(), SystemOpsError> {
        if self.issue().is_some() {
            return Err(denied());
        }
        let current = self
            .origin
            .manager
            .open_document(SystemTarget::Mirrorlist.id())?;
        if self.origin.file.same_revision(&current) {
            Ok(())
        } else {
            Err(stale())
        }
    }

    pub fn review(&self, undo: bool) -> Result<MirrorChange, SystemOpsError> {
        self.verify()?;
        let file = &self.origin.file;
        let proposed = if undo && self.can_undo() {
            file.undo_text().flatten().ok_or_else(denied)?.to_owned()
        } else if !undo && self.dirty() {
            let order: Vec<_> = self.entries.iter().map(|e| (e.id, e.enabled)).collect();
            self.origin.layout.render(&order).map_err(|_| denied())?
        } else {
            return Err(denied());
        };
        SystemTarget::Mirrorlist
            .validate(Some(file.text()), Some(&proposed))
            .map_err(|_| denied())?;
        if proposed == file.text() {
            return Err(denied());
        }
        // Only changed Server rows are shown. The validated transformation
        // guarantees no hidden delta in comments, directives or line endings.
        // Linear and bounded even for thousands of identical mirror addresses.
        let mut pages = Vec::new();
        let mut diff = String::new();
        let mut rows = 0;
        for (i, (a, b)) in file.text().lines().zip(proposed.lines()).enumerate() {
            if a != b {
                diff.push_str(&format!("@@ {} @@\n- {a}\n+ {b}\n", i + 1));
                rows += 1;
                if rows == 24 {
                    pages.push(std::mem::take(&mut diff));
                    rows = 0
                }
            }
        }
        if !diff.is_empty() {
            pages.push(diff)
        }
        Ok(MirrorChange {
            origin: self.origin.clone(),
            undo,
            proposed: proposed.into(),
            pages: Arc::new(pages),
        })
    }
}

#[derive(Clone)]
pub struct MirrorChange {
    origin: Arc<Origin>,
    undo: bool,
    proposed: Arc<str>,
    pages: Arc<Vec<String>>,
}

impl MirrorChange {
    pub fn diff_pages(&self) -> &[String] {
        &self.pages
    }
    pub async fn apply(self) -> Result<MirrorWorkspace, SystemOpsError> {
        let manager = &self.origin.manager;
        let file = &self.origin.file;
        let after = if self.undo {
            manager.undo_document(file).await?
        } else {
            manager.save_document(file, &self.proposed).await?
        };
        if after.text() != self.proposed.as_ref() || after.mirror_source().is_err() {
            return Err(SystemOpsError::CommandFailed(
                "config-readback-failed".into(),
            ));
        }
        Ok(MirrorWorkspace::from_document(manager.clone(), after))
    }
}

#[cfg(test)]
#[path = "tests/workspace.rs"]
mod tests;
