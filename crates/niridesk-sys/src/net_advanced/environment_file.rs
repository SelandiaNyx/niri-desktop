//! Shared transaction for the two private environment.d files. Each domain
//! validates and patches its own keys. We lock the directory, compare the exact
//! observed bytes and mode, save a private inverse, atomically publish and read
//! back. No path comes from backup content, and no login environment is mutated.

mod document;
pub(crate) use document::{assignment, check_document, patch_assignments, proxy_key};

use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::db::sha256_bytes;
use crate::fs_safe::resolve_xdg_dir_strict;
use crate::managed_file::{DirectoryLock, Image, anchored, open_dir, replace, same_dir};
use crate::system_ops::SystemOpsError;
use document::validate_edit;

pub(crate) const LIMIT: usize = 256 * 1024;
const JOURNAL_LIMIT: usize = 7 * LIMIT;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Kind {
    Proxy,
    Variables,
}

impl Kind {
    fn leaf(self) -> &'static str {
        match self {
            Self::Proxy => "60-niridesk-proxy.conf",
            Self::Variables => "61-niridesk-user-env.conf",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Identity {
    dev: u64,
    ino: u64,
}

fn identity(dir: &File) -> io::Result<Identity> {
    let m = dir.metadata()?;
    Ok(Identity {
        dev: m.dev(),
        ino: m.ino(),
    })
}

#[derive(PartialEq, Eq, Serialize, Deserialize)]
struct Fingerprint {
    digest: [u8; 32],
    mode: u32,
}

fn fingerprint(image: &Option<Image>) -> Option<Fingerprint> {
    image.as_ref().map(|i| Fingerprint {
        digest: sha256_bytes(i.text.as_bytes()),
        mode: i.mode,
    })
}

/// Only the previous bytes must be recoverable. The new state is compared by
/// digest to avoid storing a second copy of current proxy credentials.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    version: u8,
    kind: Kind,
    parent: Identity,
    before: Option<Image>,
    before_fingerprint: Option<Fingerprint>,
    after: Option<Fingerprint>,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Snapshot {
    kind: Kind,
    folder: PathBuf,
    history: PathBuf,
    parent: Option<Identity>,
    image: Option<Image>,
    history_id: Option<[u8; 32]>,
    undo: Option<Option<String>>,
}

fn refused() -> io::Error {
    io::Error::new(
        ErrorKind::PermissionDenied,
        "unsafe environment.d path or undo record",
    )
}

fn changed() -> SystemOpsError {
    SystemOpsError::Io(io::Error::new(
        ErrorKind::AlreadyExists,
        "environment.d state changed",
    ))
}

fn map_error(err: io::Error) -> SystemOpsError {
    match err.kind() {
        ErrorKind::PermissionDenied | ErrorKind::NotADirectory => {
            SystemOpsError::PermissionDenied("untrusted environment.d path".into())
        }
        ErrorKind::InvalidData => SystemOpsError::Validation("invalid environment.d file".into()),
        _ => SystemOpsError::Io(err),
    }
}

// A missing directory is a valid empty state on the first read. Only a
// confirmed write may create it. Never chmod an existing shared XDG directory.
fn folder(path: &Path, create: bool) -> io::Result<Option<File>> {
    if !path.is_absolute() || path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(refused());
    }
    let mut parent = File::open("/")?;
    for part in path.components() {
        let Component::Normal(part) = part else {
            continue;
        };
        // Walk one component at a time through a pinned parent. A swapped
        // ancestor must not redirect creation of our backup directory.
        let current = anchored(&parent).join(part);
        let child = || {
            OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_PATH | libc::O_DIRECTORY | libc::O_NOFOLLOW)
                .open(&current)
        };
        parent = match child() {
            Ok(dir) => dir,
            Err(e) if e.kind() == ErrorKind::NotFound && !create => return Ok(None),
            Err(e) if e.kind() == ErrorKind::NotFound => {
                if let Err(err) = fs::DirBuilder::new().mode(0o700).create(&current)
                    && err.kind() != ErrorKind::AlreadyExists
                {
                    return Err(err);
                }
                open_dir(&current)?
            }
            Err(e) => return Err(e),
        };
    }
    let dir = open_dir(&anchored(&parent).join("."))?;
    if !same_dir(&dir, path)? {
        return Err(refused());
    }
    Ok(Some(dir))
}

impl Snapshot {
    pub fn load(kind: Kind) -> Result<Self, SystemOpsError> {
        let config = resolve_xdg_dir_strict("XDG_CONFIG_HOME", ".config")?;
        let state = resolve_xdg_dir_strict("XDG_STATE_HOME", ".local/state")?;
        Self::read(
            kind,
            config.join("environment.d"),
            state.join("niridesk/environment-history"),
        )
    }

    /// Explicit-path callers (including isolated fixtures) do not consult the
    /// live user's XDG state. Backup files lack the .conf suffix.
    pub fn at(kind: Kind, path: &Path) -> Result<Self, SystemOpsError> {
        if path.file_name().is_none_or(|name| name != kind.leaf()) {
            return Err(map_error(refused()));
        }
        let dir = path.parent().ok_or_else(|| map_error(refused()))?;
        Self::read(kind, dir.into(), dir.join(".niridesk-history"))
    }

    // Passive observers must not load undo records, which may contain old
    // credentials, or create missing files. Reuse the editor's path checks.
    fn observe(
        kind: Kind,
        folder_path: &Path,
    ) -> Result<(Option<Identity>, Option<Image>), SystemOpsError> {
        let dir = folder(folder_path, false).map_err(map_error)?;
        let image = if let Some(dir) = &dir {
            Image::read(&anchored(dir).join(kind.leaf()), LIMIT).map_err(map_error)?
        } else {
            None
        };
        let parent = dir.as_ref().map(identity).transpose()?;
        Ok((parent, image))
    }

    pub(super) fn saved_proxy_text(config_root: &Path) -> Result<Option<String>, SystemOpsError> {
        let (_, image) = Self::observe(Kind::Proxy, &config_root.join("environment.d"))?;
        Ok(image.map(|image| image.text))
    }

    fn read(kind: Kind, folder_path: PathBuf, history: PathBuf) -> Result<Self, SystemOpsError> {
        let (parent, image) = Self::observe(kind, &folder_path)?;
        let mut out = Self {
            kind,
            folder: folder_path,
            history,
            parent,
            image,
            history_id: None,
            undo: None,
        };
        validate_edit(kind, out.text(), out.text())?;
        if let Some(id) = parent
            && let Ok(Some(store)) = folder(&out.history, false)
            && let Ok(Some(saved)) = out.read_record(&store, id)
        {
            out.history_id = Some(sha256_bytes(saved.text.as_bytes()));
            if let Ok(record) = out.decode(id, &saved) {
                out.undo = Some(record.before.map(|image| image.text));
            }
        }
        Ok(out)
    }

    pub fn refresh(&self) -> Result<Self, SystemOpsError> {
        let next = Self::read(self.kind, self.folder.clone(), self.history.clone())?;
        if next.image != self.image
            || next.history_id != self.history_id
            || next.parent != self.parent
        {
            return Err(changed());
        }
        Ok(next)
    }
    pub fn path(&self) -> PathBuf {
        self.folder.join(self.kind.leaf())
    }
    pub fn text(&self) -> &str {
        self.image.as_ref().map_or("", |i| i.text.as_str())
    }
    pub fn exists(&self) -> bool {
        self.image.is_some()
    }
    /// Outer None means undo is unavailable. Inner None means undo deletes
    /// the file, distinct from restoring a zero-byte file.
    pub fn undo_text(&self) -> Option<Option<&str>> {
        self.undo.as_ref().map(|prior| prior.as_deref())
    }
    pub fn can_undo(&self) -> bool {
        self.undo_text().is_some()
    }

    fn record_name(&self, id: Identity) -> String {
        format!("{}-{:x}-{:x}.json", self.kind.leaf(), id.dev, id.ino)
    }

    fn read_record(&self, store: &File, id: Identity) -> io::Result<Option<Image>> {
        if store.metadata()?.mode() & 0o077 != 0 {
            return Err(refused());
        }
        let record = Image::read(&anchored(store).join(self.record_name(id)), JOURNAL_LIMIT)?;
        if record.as_ref().is_some_and(|r| r.mode != 0o600) {
            return Err(refused());
        }
        Ok(record)
    }

    fn decode(&self, id: Identity, saved: &Image) -> io::Result<Record> {
        let record: Record = serde_json::from_str(&saved.text).map_err(|_| refused())?;
        if record.version != 1
            || record.kind != self.kind
            || record.parent != id
            || record.after != fingerprint(&self.image)
            || record.before_fingerprint != fingerprint(&record.before)
            || record.before == self.image
        {
            return Err(refused());
        }
        if let Some(before) = &record.before {
            before.validate(LIMIT)?;
        }
        let prior = record.before.as_ref().map_or("", |i| i.text.as_str());
        self.validate_proposed(Some(prior)).map_err(|_| refused())?;
        Ok(record)
    }

    fn lock(&self, create: bool) -> Result<(DirectoryLock, Identity), SystemOpsError> {
        let dir = folder(&self.folder, create && self.parent.is_none())
            .map_err(map_error)?
            .ok_or_else(changed)?;
        let lock = DirectoryLock::acquire(dir)?;
        let id = identity(&lock)?;
        if self.parent.is_some_and(|seen| seen != id)
            || Image::read(&anchored(&lock).join(self.kind.leaf()), LIMIT).map_err(map_error)?
                != self.image
        {
            return Err(changed());
        }
        Ok((lock, id))
    }

    fn reread(&self, dir: &File, expected: &Option<Image>) -> Result<Self, SystemOpsError> {
        if !same_dir(dir, &self.folder)? {
            return Err(changed());
        }
        let next = Self::read(self.kind, self.folder.clone(), self.history.clone())?;
        if &next.image != expected || next.parent != Some(identity(dir)?) {
            return Err(changed());
        }
        Ok(next)
    }

    /// Pure preflight for the raw editor. Compare against the captured text,
    /// not a later disk read. Save and undo recheck the revision under lock.
    pub fn validate_proposed(&self, content: Option<&str>) -> Result<(), SystemOpsError> {
        let raw = content.unwrap_or_default();
        if raw.len() > LIMIT {
            return Err(SystemOpsError::Validation(
                "environment.d file too large".into(),
            ));
        }
        validate_edit(self.kind, self.text(), raw)
    }

    pub fn save(&self, content: Option<String>) -> Result<Self, SystemOpsError> {
        self.validate_proposed(content.as_deref())?;
        let desired = content.map(|text| Image { text, mode: 0o600 });
        if let Some(image) = &desired {
            image.validate(LIMIT)?;
        }
        if (!self.exists() && desired.is_none()) || desired == self.image {
            return self.refresh();
        }
        let (dir, id) = self.lock(true)?;
        let history = folder(&self.history, true)
            .map_err(map_error)?
            .ok_or_else(changed)?;
        let old_record = self.read_record(&history, id).map_err(map_error)?;
        if old_record
            .as_ref()
            .map(|old| sha256_bytes(old.text.as_bytes()))
            != self.history_id
        {
            return Err(changed());
        }
        let record = Record {
            version: 1,
            kind: self.kind,
            parent: id,
            before: self.image.clone(),
            before_fingerprint: fingerprint(&self.image),
            after: fingerprint(&desired),
        };
        let text = serde_json::to_string(&record).map_err(|_| map_error(refused()))?;
        let next_record = Some(Image { text, mode: 0o600 });
        let name = self.record_name(id);
        // An unwriteable backup must block the change. Roll the journal back
        // only if neither our staged record nor the live target has changed.
        replace(&history, &name, JOURNAL_LIMIT, &old_record, &next_record)?;
        if !same_dir(&history, &self.history)?
            || self.read_record(&history, id)? != next_record
            || !same_dir(&dir, &self.folder)?
        {
            return Err(changed());
        }
        if let Err(err) = replace(&dir, self.kind.leaf(), LIMIT, &self.image, &desired) {
            if Image::read(&anchored(&dir).join(self.kind.leaf()), LIMIT)? == self.image {
                replace(&history, &name, JOURNAL_LIMIT, &next_record, &old_record)?;
            }
            return Err(map_error(err));
        }
        let after = self.reread(&dir, &desired)?;
        if !after.can_undo()
            || after.history_id
                != next_record
                    .as_ref()
                    .map(|r| sha256_bytes(r.text.as_bytes()))
        {
            return Err(changed());
        }
        Ok(after)
    }

    pub fn undo(&self) -> Result<Self, SystemOpsError> {
        if !self.can_undo() {
            return Err(changed());
        }
        let expected = self.history_id.ok_or_else(changed)?;
        let (dir, id) = self.lock(false)?;
        let history = folder(&self.history, false)
            .map_err(map_error)?
            .ok_or_else(changed)?;
        let saved = self.read_record(&history, id)?.ok_or_else(changed)?;
        if sha256_bytes(saved.text.as_bytes()) != expected {
            return Err(changed());
        }
        let previous = self.decode(id, &saved)?.before;
        if !same_dir(&history, &self.history)? || !same_dir(&dir, &self.folder)? {
            return Err(changed());
        }
        replace(&dir, self.kind.leaf(), LIMIT, &self.image, &previous)?;
        self.reread(&dir, &previous)?;
        replace(
            &history,
            &self.record_name(id),
            JOURNAL_LIMIT,
            &Some(saved),
            &None,
        )?;
        self.reread(&dir, &previous)
    }
}

#[cfg(test)]
mod tests;
