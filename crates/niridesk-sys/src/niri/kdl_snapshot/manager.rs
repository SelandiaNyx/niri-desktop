//! Worker-only entry points. A row carries the exact immutable archive proof
//! that was listed. An apply accepts only indices from the reviewed graph.
//! Never expose archived text, live command lines or a caller-supplied path.

use super::{
    archive::{self, Archive, Origin, Store},
    capture::Capture,
    restore,
};
use crate::niri::{ConfigSnapshotMeta, default_niri_config_path, includes::Tree};
use std::{
    ffi::OsStr,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
};

pub(super) const LIMIT: usize = 512 * 1024;
pub(super) const TOTAL: usize = 8 * 1024 * 1024;
pub(super) const FILES: usize = 128;

pub(super) fn invalid() -> io::Error {
    ErrorKind::InvalidData.into()
}
pub(super) fn changed() -> io::Error {
    ErrorKind::AlreadyExists.into()
}
pub(super) fn missing() -> io::Error {
    ErrorKind::NotFound.into()
}

#[derive(Clone, Debug)]
pub struct NiriSnapshotManager {
    pub(super) niri_dir: PathBuf,
    pub(super) snapshots_root: PathBuf,
}

impl NiriSnapshotManager {
    pub fn new(niri_dir: impl Into<PathBuf>, snapshots_root: impl Into<PathBuf>) -> Self {
        Self {
            niri_dir: niri_dir.into(),
            snapshots_root: snapshots_root.into(),
        }
    }

    pub fn from_default_paths() -> Self {
        let config = default_niri_config_path();
        let root = config.parent().unwrap_or_else(|| Path::new("."));
        Self::new(root, crate::db::state_root_dir().join("recovery-snapshots"))
    }

    pub(super) fn config(&self) -> PathBuf {
        self.niri_dir.join("config.kdl")
    }

    pub(super) fn installation(&self) -> io::Result<(PathBuf, String)> {
        let (root, stamp) = Tree::installation(&self.config())?;
        if !self.snapshots_root.is_absolute()
            || [&root, &self.niri_dir].iter().any(|path| {
                path.starts_with(&self.snapshots_root) || self.snapshots_root.starts_with(path)
            })
        {
            return Err(invalid());
        }
        Ok((root, stamp))
    }

    pub fn prepare_backup(&self) -> io::Result<KdlBackupDraft> {
        let source = Capture::live(self)?;
        let destination = archive::destination(&self.snapshots_root)?;
        Ok(KdlBackupDraft {
            manager: self.clone(),
            source,
            destination,
        })
    }

    pub fn backups(&self) -> io::Result<KdlBackupIndex> {
        archive::index(self)
    }

    /// Only for an exact archive baseline. The normal UI uses the previously
    /// listed KdlBackup directly so replacing a row cannot authorize a write.
    pub fn inspect_snapshot(&self, id: &str) -> io::Result<KdlRestoreReview> {
        if !archive::safe_id(id) {
            return Err(invalid());
        }
        self.backups()?
            .entries
            .into_iter()
            .find(|x| x.meta.id == id)
            .ok_or_else(missing)?
            .review()
    }
}

pub struct KdlBackupDraft {
    manager: NiriSnapshotManager,
    source: Capture,
    destination: archive::Destination,
}

impl KdlBackupDraft {
    pub fn paths(&self) -> impl Iterator<Item = &str> {
        self.source.files.keys().map(String::as_str)
    }
    pub fn skipped_links(&self) -> usize {
        self.source.links
    }
    pub fn bytes(&self) -> usize {
        self.source.files.values().map(|v| v.data.len()).sum()
    }

    pub fn save(&self, label: &str) -> io::Result<KdlBackup> {
        if archive::destination(&self.manager.snapshots_root)? != self.destination {
            return Err(changed());
        }
        self.source.verify(&self.manager)?;
        let store = Store::create(&self.manager, &self.destination)?;
        let lock = store.dir.lock()?;
        self.source.verify(&self.manager)?;
        let archive = Archive::manual(&self.source, label)?;
        let image = store.write(&lock, &archive, None, || self.source.verify(&self.manager))?;
        store.row(&archive, &image)
    }
}

#[derive(Default)]
pub struct KdlBackupIndex {
    pub entries: Vec<KdlBackup>,
    /// Date IDs and declared file counts from the earliest factory bundles.
    /// Only read-only summaries are exposed, never their absolute paths.
    pub factory_bundles: Vec<(String, usize)>,
    pub unreadable: usize,
    pub limited: bool,
    // A background backup must not make another reviewed entry invisible.
    pub(super) local_bytes: usize,
    pub(super) local_incomplete: bool,
}

#[derive(Clone)]
pub struct KdlBackup {
    pub(super) manager: NiriSnapshotManager,
    pub(super) meta: ConfigSnapshotMeta,
    pub(super) origin: Origin,
    pub(super) removed: bool,
    pub(super) automatic: bool,
    pub(super) scheduled: Option<(i64, String)>,
    pub(super) pending: bool,
    pub(super) links: usize,
}

impl KdlBackup {
    pub fn meta(&self) -> &ConfigSnapshotMeta {
        &self.meta
    }
    pub fn is_legacy(&self) -> bool {
        matches!(self.origin, Origin::Legacy(_))
    }
    pub fn removed(&self) -> bool {
        self.removed
    }
    pub fn automatic(&self) -> bool {
        self.automatic
    }
    pub fn scheduled(&self) -> bool {
        self.scheduled.is_some()
    }

    /// A user can keep a scheduled copy indefinitely. The original contents
    /// and timestamp survive, and rotation can no longer select this row.
    pub fn keep_as_manual(&self) -> io::Result<()> {
        if !self.scheduled() || self.removed {
            return Err(invalid());
        }
        let store = Store::open(&self.manager)?;
        let lock = store.dir.lock()?;
        let (mut archive, image) = store.exact(self)?;
        archive.scheduled = None;
        store.write(&lock, &archive, Some(&image), || Ok(()))?;
        Ok(())
    }
    pub fn interrupted(&self) -> bool {
        self.pending
    }
    pub fn skipped_links(&self) -> usize {
        self.links
    }

    pub fn review(&self) -> io::Result<KdlRestoreReview> {
        if self.removed {
            return Err(invalid());
        }
        restore::review(self)
    }

    /// Moving to Deleted never traverses or unlinks an archive tree.
    /// A separate fresh review of an already deleted record allows erasure.
    pub fn toggle_deleted(&self) -> io::Result<()> {
        self.update(false)
    }
    pub fn erase_deleted(&self) -> io::Result<()> {
        self.update(true)
    }

    fn update(&self, erase: bool) -> io::Result<()> {
        if self.is_legacy() || erase && !self.removed {
            return Err(invalid());
        }
        let store = Store::open(&self.manager)?;
        let lock = store.dir.lock()?;
        let (mut archive, image) = store.exact(self)?;
        if erase {
            lock.replace(
                OsStr::new(&archive.name()),
                archive::RECORD,
                Some(&image),
                None,
                |_| store.verify(),
            )?;
        } else {
            archive.removed = !archive.removed;
            // Restoring from Deleted is a deliberate request to keep this
            // copy. A schedule must not immediately delete it a second time.
            if !archive.removed {
                archive.scheduled = None;
            }
            store.write(&lock, &archive, Some(&image), || Ok(()))?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KdlFileStatus {
    Ready,
    Create,
    Remove,
    Unchanged,
    Inactive,
    Screen,
    Protected,
    Unverified,
    DifferentInstallation,
    Legacy,
    Superseded,
    Unconfirmed,
}

impl KdlFileStatus {
    pub fn selectable(self) -> bool {
        matches!(self, Self::Ready | Self::Create | Self::Remove)
    }
}

pub struct KdlFileReview {
    pub(super) relative: String,
    pub(super) status: KdlFileStatus,
    pub(super) diff: String,
    pub(super) parent: Option<(u64, u64)>,
}
impl KdlFileReview {
    pub fn path(&self) -> &str {
        &self.relative
    }
    pub fn status(&self) -> KdlFileStatus {
        self.status
    }
    /// Only recognized presentation keys and bounded public values.
    pub fn diff(&self) -> &str {
        &self.diff
    }
}

pub struct KdlRestoreReview {
    pub(super) row: KdlBackup,
    pub(super) archive: Archive,
    pub(super) files: Vec<KdlFileReview>,
    pub(super) tree: Option<Tree>,
}

impl KdlRestoreReview {
    pub fn files(&self) -> &[KdlFileReview] {
        &self.files
    }
    /// Revalidates every intermediate tree in a private directory. Returns
    /// the precise backup required to undo this particular selection.
    pub fn apply(&self, selected: &[usize]) -> io::Result<KdlBackup> {
        restore::apply(self, selected, super::stage::validate, |_| Ok(()))
    }
}
