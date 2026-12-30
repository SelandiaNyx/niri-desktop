//! One reviewed view of wallpaper.json. A save compares the proposed model
//! with this view, then edits the original bytes of the affected fields only.
//! An unrelated later save can coexist with undo of this one. Methods doing
//! I/O belong on workers. No renderer, IPC or process effects.

use super::super::WallpaperError;
use super::WallpaperStateFile;
use crate::fs_safe::transaction::Snapshot;
use std::{
    fmt,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    sync::Arc,
};

mod fields;
mod items;
mod journal;
mod storage;
#[cfg(test)]
mod tests;

pub(super) const LIMIT: usize = 4 * 1024 * 1024;
const EMPTY: &str = "{}\n";

fn conflict() -> io::Error {
    ErrorKind::AlreadyExists.into()
}

fn invalid() -> io::Error {
    ErrorKind::InvalidData.into()
}

fn parse(bytes: &[u8]) -> io::Result<WallpaperStateFile> {
    if bytes.len() > LIMIT {
        return Err(ErrorKind::FileTooLarge.into());
    }
    let raw = text(bytes)?;
    let body = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    // A second spelling of the same key, including an escaped alias, must
    // not silently shadow an extension or another editor's mutation.
    crate::json_document::Object::parse(body, fields::MAX_KEYS)?;
    serde_json::from_str(body).map_err(|_| invalid())
}

fn text(bytes: &[u8]) -> io::Result<&str> {
    std::str::from_utf8(bytes).map_err(|_| invalid())
}

struct View {
    path: PathBuf,
    root: Option<(u64, u64)>,
    image: Option<Snapshot>,
    values: WallpaperStateFile,
    record: Option<journal::Record>,
    allow_undo: bool,
}

impl View {
    fn raw(&self) -> io::Result<&str> {
        self.image.as_ref().map_or(Ok(EMPTY), |s| text(&s.data))
    }

    fn same_version(&self, other: &Self) -> bool {
        self.root == other.root && self.image == other.image && self.path == other.path
    }
}

/// Cheaply cloneable editing evidence. Keep the instance returned by a
/// successful commit to undo that action even if another control has saved
/// an unrelated edit since then. Never log paths, selections or extensions.
#[derive(Clone)]
pub struct WallpaperDocument(Arc<View>);

impl fmt::Debug for WallpaperDocument {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WallpaperDocument")
            .field("exists", &self.0.image.is_some())
            .field("can_undo", &self.can_undo())
            .finish_non_exhaustive()
    }
}

impl WallpaperDocument {
    /// A missing file gives a read-only default without creating anything.
    /// An unreadable or malformed file never becomes a writable fallback.
    pub fn open(path: &Path) -> Result<Self, WallpaperError> {
        Ok(Self(Arc::new(View::open(path)?)))
    }

    /// Re-open the same scoped path for a fresh review or an IPC readback.
    pub fn reopen(&self) -> Result<Self, WallpaperError> {
        Self::open(&self.0.path)
    }

    pub fn values(&self) -> &WallpaperStateFile {
        &self.0.values
    }

    /// Bind an IPC acknowledgement to exactly the reviewed version. The
    /// normal peer checks still authorize each command. Both the directory
    /// and the file identity matter, even for a byte-identical rewrite.
    pub fn revision(&self) -> [u8; 32] {
        use niridesk_config::proof;
        let scope = proof::scope_key("wallpaper-review-v1", &self.0.path);
        let version = proof::version(&scope, self.0.image.as_ref());
        let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
        hash.update(version.as_bytes());
        if let Some((dev, ino)) = self.0.root {
            hash.update(&dev.to_be_bytes());
            hash.update(&ino.to_be_bytes());
        }
        let mut out = [0; 32];
        out.copy_from_slice(hash.finish().as_ref());
        out
    }

    pub(in crate::wallpaper_engine) fn covers(&self, path: &Path) -> bool {
        self.0.path == path
    }

    /// A new file in the reviewed directory can carry a favorite edit.
    /// A replacement directory at the same path belongs to another review
    /// scope, even when the original file itself was moved back into it.
    /// This never substitutes for a strict is_current check or commit.
    pub(in crate::wallpaper_engine) fn same_scope(&self, other: &Self) -> bool {
        self.0.path == other.0.path && self.0.root.is_some() && self.0.root == other.0.root
    }

    pub fn is_current(&self) -> Result<bool, WallpaperError> {
        Ok(self.0.is_current()?)
    }

    /// Compare proposed against this view, never against a refreshed model.
    /// The result includes unrelated fields read back from the live file.
    pub fn commit(&self, proposed: &WallpaperStateFile) -> Result<Self, WallpaperError> {
        self.commit_inner(proposed, false)
    }

    /// Use for anything that will apply a whole layout. Untouched inputs,
    /// including the fallback video, mute and pause, also need consent.
    /// publish() rechecks this exact live view after taking the lock.
    pub fn commit_reviewed(&self, proposed: &WallpaperStateFile) -> Result<Self, WallpaperError> {
        self.commit_inner(proposed, true)
    }

    fn commit_inner(
        &self,
        proposed: &WallpaperStateFile,
        strict: bool,
    ) -> Result<Self, WallpaperError> {
        let edits = fields::Edits::between(self.values(), proposed)?;
        let mut live = View::open(&self.0.path)?;
        if strict && !self.0.same_version(&live) {
            return Err(conflict().into());
        }
        if edits.is_empty() {
            // A no-op must not hand an audio control the undo capability
            // of a selection another controller just committed.
            live.allow_undo = false;
            return Ok(Self(Arc::new(live)));
        }
        if !self.0.same_version(&live) {
            // A first writer cannot adopt an unexpected file. Even a byte-
            // identical external replacement is a distinct state version.
            let prior = self.0.image.as_ref().ok_or_else(conflict)?;
            let current = live.image.as_ref().ok_or_else(conflict)?;
            if self.0.root != live.root
                || prior.data == current.data
                || prior.stamp.mode != current.stamp.mode
                || prior.stamp.gid != current.stamp.gid
            {
                return Err(conflict().into());
            }
            journal::check_merge(&self.0, &live, &edits)?;
        }
        let next = edits.render(self.0.raw()?, live.raw()?)?;
        let actual = parse(next.as_bytes())?;
        if strict && actual != *proposed {
            return Err(invalid().into());
        }
        // Verify the exact replay that a future receipt must also pass.
        let checked = fields::Edits::between(&live.values, &actual)?;
        if checked != edits || checked.render(live.raw()?, live.raw()?)? != next {
            return Err(invalid().into());
        }
        live.publish(Some(&next), &checked, false)
            .map_err(Into::into)
    }

    /// This is a local capability hint. Undo always rechecks the disk file,
    /// receipt and affected fields, even if the caller just read this flag.
    pub fn can_undo(&self) -> bool {
        self.0.allow_undo
            && self
                .0
                .record
                .as_ref()
                .is_some_and(journal::Record::reversible)
    }

    pub fn undo(&self) -> Result<Self, WallpaperError> {
        self.undo_inner(false)
    }

    /// The complete preimage can be shown before the user chooses to undo.
    /// It never authorizes playback without a successful strict transaction.
    pub fn undo_preview(&self) -> Result<WallpaperStateFile, WallpaperError> {
        let proof = self
            .0
            .record
            .as_ref()
            .filter(|_| self.can_undo())
            .ok_or_else(conflict)?;
        Ok(parse(proof.before.as_deref().unwrap_or(EMPTY).as_bytes())?)
    }

    pub fn undo_reviewed(&self) -> Result<Self, WallpaperError> {
        self.undo_inner(true)
    }

    fn undo_inner(&self, strict: bool) -> Result<Self, WallpaperError> {
        let proof = self
            .0
            .record
            .as_ref()
            .filter(|p| self.0.allow_undo && p.reversible())
            .ok_or_else(conflict)?;
        let live = View::open(&self.0.path)?;
        let current = live.record.as_ref().ok_or_else(conflict)?;
        if self.0.root != live.root || (strict && !self.0.same_version(&live)) {
            return Err(conflict().into());
        }
        let edits = proof.edits(&self.0)?;
        let next = if self.0.same_version(&live) {
            if !proof.same_receipt(current) {
                return Err(conflict().into());
            }
            proof.before.clone()
        } else {
            // Later unrelated writes can outlive the backup slot. An issued
            // document retains its own checked preimage. The current receipt
            // must still name this action as the last writer of every leaf.
            proof.authorizes(current, &edits)?;
            let before = proof.before.as_deref().unwrap_or(EMPTY);
            Some(edits.reverse(before, self.0.raw()?, live.raw()?)?)
        };
        if let Some(raw) = &next {
            parse(raw.as_bytes())?;
        }
        live.publish(next.as_deref(), &edits, true)
            .map_err(Into::into)
    }

    pub(super) fn create_or_check(
        path: &Path,
        values: &WallpaperStateFile,
    ) -> Result<(), WallpaperError> {
        let current = View::open(path)?;
        if current.image.is_some() {
            return if current.values == *values {
                Ok(())
            } else {
                Err(conflict().into())
            };
        }
        let raw = canonical(values)?;
        let edits = fields::Edits::creation();
        current.publish(Some(&raw), &edits, false)?;
        Ok(())
    }
}

fn canonical(values: &WallpaperStateFile) -> io::Result<String> {
    let mut raw = serde_json::to_string_pretty(values).map_err(|_| invalid())?;
    raw.push('\n');
    if parse(raw.as_bytes())? != *values {
        return Err(invalid());
    }
    Ok(raw)
}
