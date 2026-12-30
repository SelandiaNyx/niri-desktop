//! One private, bounded record per backup. Its ID is generated independently
//! of the label. Canonical decoding rejects duplicate keys and unrecognized
//! fields. A removed record stays recoverable until explicitly erased.

use super::{
    capture::Capture,
    manager::{FILES, KdlBackup, LIMIT, NiriSnapshotManager, TOTAL, changed, invalid, missing},
};
use crate::{
    fs_safe::{
        effective_uid,
        transaction::{Directory, Lock, Snapshot},
    },
    niri::{ConfigSnapshotMeta, includes},
    text_sanitize::sanitize_single_line,
};
use niridesk_config::proof;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    ffi::OsStr,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

mod factory;
mod index;
pub(super) use index::{index, legacy_files};

pub(super) const RECORD: usize = 20 * 1024 * 1024;
const FOLDER: &str = "private-v2";

#[derive(Clone)]
pub(super) enum Origin {
    Local { dir: (u64, u64), stamp: String },
    Legacy(String),
}

pub(super) fn safe_id(id: &str) -> bool {
    let Some(body) = id.strip_prefix("snap-") else {
        return false;
    };
    let (when, tail) = body.split_once('-').unwrap_or((body, ""));
    (1..=20).contains(&when.len())
        && when.bytes().all(|v| v.is_ascii_digit())
        && tail.len() <= 64
        && tail.bytes().all(|v| v.is_ascii_alphanumeric() || v == b'-')
        && !id.ends_with('-')
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Item {
    pub text: Option<String>,
    // Absent for manual backups and for an unconfirmed individual write.
    pub installed: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Archive {
    pub id: String,
    pub label: String,
    pub scope: String,
    pub created: u64,
    pub links: usize,
    pub removed: bool,
    pub automatic: bool,
    // Before-restore records have per-file installed versions. Scheduled
    // records are full backups. Absence must re-encode exactly like v2.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheduled: Option<i64>,
    pub pending: bool,
    pub files: BTreeMap<String, Item>,
}

impl Archive {
    pub fn new(scope: String, automatic: bool) -> io::Result<Self> {
        let created = u64::try_from(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|_| invalid())?
                .as_millis(),
        )
        .map_err(|_| invalid())?;
        Ok(Self {
            id: format!("snap-{created}-{}", proof::new_nonce()?),
            scope,
            created,
            automatic,
            scheduled: None,
            pending: automatic,
            removed: false,
            links: 0,
            label: String::new(),
            files: BTreeMap::new(),
        })
    }

    pub fn manual(copy: &Capture, label: &str) -> io::Result<Self> {
        let mut record = Self::new(copy.scope.clone(), false)?;
        record.label = sanitize_single_line(label, 120);
        record.links = copy.links;
        record.copy_files(copy)?;
        Ok(record)
    }

    pub fn copy_files(&mut self, copy: &Capture) -> io::Result<()> {
        for (key, file) in &copy.files {
            self.files.insert(
                key.clone(),
                Item {
                    text: Some(
                        std::str::from_utf8(&file.data)
                            .map_err(|_| invalid())?
                            .to_owned(),
                    ),
                    installed: None,
                },
            );
        }
        Ok(())
    }

    fn check(&self) -> io::Result<()> {
        if !self
            .id
            .strip_prefix(&format!("snap-{}-", self.created))
            .is_some_and(proof::is_token)
            || !proof::is_token(&self.scope)
            || self.label != sanitize_single_line(&self.label, 120)
            || self
                .scheduled
                .is_some_and(|slot| self.automatic || slot < 0)
            || self.links > 16384
            || self.files.is_empty()
            || self.files.len() > FILES
            || !self.automatic && (!self.files.contains_key("config.kdl") || self.pending)
        {
            return Err(invalid());
        }
        let mut remaining = TOTAL;
        for (path, item) in &self.files {
            includes::relative(path)?;
            let size = item.text.as_deref().map_or(0, str::len);
            if size > LIMIT
                || !self.automatic && (item.text.is_none() || item.installed.is_some())
                || self.automatic && !self.pending && item.installed.is_none()
                || item
                    .installed
                    .as_deref()
                    .is_some_and(|s| !proof::is_token(s))
            {
                return Err(invalid());
            }
            remaining = remaining.checked_sub(size).ok_or_else(invalid)?;
        }
        Ok(())
    }

    pub(super) fn bytes(&self) -> io::Result<Vec<u8>> {
        self.check()?;
        let bytes = serde_json::to_vec(self).map_err(|_| invalid())?;
        if bytes.len() > RECORD {
            return Err(ErrorKind::FileTooLarge.into());
        }
        Ok(bytes)
    }

    pub fn name(&self) -> String {
        format!("{}.json", self.id)
    }
}

/// Also bind the nearest owned ancestor when the history has never been
/// created. Opening the review alone must not touch XDG state.
#[derive(PartialEq, Eq)]
pub(super) struct Destination(PathBuf, (u64, u64));

impl Destination {
    fn checked(&self) -> io::Result<Directory> {
        let dir = Directory::open(&self.0, effective_uid())?;
        if dir.identity()? != self.1 {
            return Err(changed());
        }
        Ok(dir)
    }
}

pub(super) fn destination(root: &Path) -> io::Result<Destination> {
    let path = root.join(FOLDER);
    for current in path.ancestors().take(32) {
        match Directory::open(current, effective_uid()) {
            Ok(dir) => {
                if current == path {
                    dir.require_private()?;
                }
                return Ok(Destination(current.to_path_buf(), dir.identity()?));
            }
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        }
    }
    Err(invalid())
}

pub(super) struct Store<'a> {
    pub dir: Directory,
    manager: &'a NiriSnapshotManager,
}

impl<'a> Store<'a> {
    pub fn create(manager: &'a NiriSnapshotManager, prior: &Destination) -> io::Result<Self> {
        let path = manager.snapshots_root.join(FOLDER);
        let mut dir = prior.checked()?;
        // Each missing descendant is created beneath an already pinned
        // handle. A replaced XDG ancestor cannot redirect the new archive.
        for name in path.strip_prefix(&prior.0).map_err(|_| invalid())?.iter() {
            dir = dir.child(name, true, true)?;
        }
        prior.checked()?;
        dir.require_private()?;
        dir.verify()?;
        Ok(Self { dir, manager })
    }

    pub fn open(manager: &'a NiriSnapshotManager) -> io::Result<Self> {
        let root = Directory::open(&manager.snapshots_root, effective_uid())?;
        let dir = root.child(OsStr::new(FOLDER), false, true)?;
        root.verify()?;
        Ok(Self { dir, manager })
    }

    pub fn verify(&self) -> io::Result<()> {
        self.dir.require_private()?;
        self.dir.verify()
    }

    fn image(&self, id: &str) -> io::Result<Snapshot> {
        if !safe_id(id) {
            return Err(invalid());
        }
        let image = self
            .dir
            .read(OsStr::new(&format!("{id}.json")), RECORD)?
            .ok_or_else(missing)?;
        if image.stamp.mode != 0o600 {
            return Err(invalid());
        }
        self.verify()?;
        Ok(image)
    }

    fn read(&self, id: &str) -> io::Result<(Archive, Snapshot)> {
        let image = self.image(id)?;
        let record = Self::decode(id, &image)?;
        Ok((record, image))
    }

    fn decode(id: &str, image: &Snapshot) -> io::Result<Archive> {
        let record: Archive = serde_json::from_slice(&image.data).map_err(|_| invalid())?;
        if record.id != id || record.bytes()? != image.data {
            return Err(invalid());
        }
        Ok(record)
    }

    pub fn exact(&self, row: &KdlBackup) -> io::Result<(Archive, Snapshot)> {
        let image = self.reviewed(row)?;
        Ok((Self::decode(&row.meta.id, &image)?, image))
    }

    /// Comparison covers the original inode, both clocks and every byte.
    /// Do not reparse a multi-megabyte archive between every pair of writes.
    pub fn reviewed(&self, row: &KdlBackup) -> io::Result<Snapshot> {
        let Origin::Local { dir, stamp } = &row.origin else {
            return Err(invalid());
        };
        if *dir != self.dir.identity()? {
            return Err(changed());
        }
        let image = self.image(&row.meta.id)?;
        if proof::version(&row.meta.id, Some(&image)) != *stamp {
            return Err(changed());
        }
        Ok(image)
    }

    pub fn write(
        &self,
        lock: &Lock<'_>,
        record: &Archive,
        expected: Option<&Snapshot>,
        verify: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<Snapshot> {
        let bytes = record.bytes()?;
        self.verify()?;
        let image = lock
            .replace(
                OsStr::new(&record.name()),
                RECORD,
                expected,
                Some((&bytes, 0o600)),
                |_| {
                    self.verify()?;
                    verify()
                },
            )?
            .ok_or_else(changed)?;
        self.verify()?;
        Ok(image)
    }

    pub fn row(&self, record: &Archive, image: &Snapshot) -> io::Result<KdlBackup> {
        Ok(KdlBackup {
            manager: self.manager.clone(),
            meta: ConfigSnapshotMeta {
                id: record.id.clone(),
                label: record.label.clone(),
                created_at_ms: record.created,
                file_count: record.files.len(),
                // Compatibility only. Neither the UI nor any mutation takes
                // an absolute path from snapshot metadata.
                snapshot_dir: self.manager.snapshots_root.join(FOLDER),
            },
            origin: Origin::Local {
                dir: self.dir.identity()?,
                stamp: proof::version(&record.id, Some(image)),
            },
            removed: record.removed,
            automatic: record.automatic,
            scheduled: record
                .scheduled
                .map(|minute| (minute, record.scope.clone())),
            pending: record.pending,
            links: record.links,
        })
    }
}
