//! Shared worker-only authority for Studio, Shell and the CLI's Shell requests.
//! Scope is exactly language.json. Never modify session_locale, the host locale
//! or the system timezone. An edit only replaces the requested member ranges.
//! Undo uses the same private journal, lock order and inode checks as the
//! appearance worker. Never take a corrupt file for a missing one.

use std::ffi::OsStr;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use niridesk_config::history::{self, History, Receipt};
use niridesk_config::proof::{self, Operation};
use niridesk_ipc::UiLocale;

use super::{LanguageConfigFile, is_valid_iana_timezone};
use crate::fs_safe::{
    effective_uid,
    transaction::{Directory, Snapshot},
};
use crate::json_document::Object;

const LIMIT: usize = 256 * 1024;
const FILE: &str = "language.json";
const HISTORY: &str = "preference-history";
const FIELDS: usize = 4096;
const EMPTY: &str = "{}\n";

fn object(raw: &str) -> io::Result<Object<'_>> {
    Object::parse(raw, FIELDS).map_err(|_| ErrorKind::InvalidData.into())
}

fn parse(raw: &str) -> io::Result<LanguageConfigFile> {
    // Serde's typed decoder alone tolerates duplicate unrecognized members.
    // Reject them too, including escaped spellings of the same key.
    object(raw)?;
    serde_json::from_str(raw).map_err(|_| ErrorKind::InvalidData.into())
}

fn raw(file: Option<&Snapshot>) -> io::Result<Option<&str>> {
    file.map(|s| std::str::from_utf8(&s.data).map_err(|_| ErrorKind::InvalidData.into()))
        .transpose()
}

/// The state directory can be absent before the first launch. A read
/// must not create it. For a write descend only from a pinned, owned
/// ancestor, preserving the mode of any pre-existing XDG directory.
fn writable_root(path: &Path, uid: u32) -> io::Result<Directory> {
    let mut missing = Vec::new();
    let mut candidate = path;
    let mut dir = loop {
        match Directory::open(candidate, uid) {
            Ok(dir) => break dir,
            Err(error) if error.kind() == ErrorKind::NotFound && missing.len() < 32 => {
                missing.push(candidate.file_name().ok_or(ErrorKind::InvalidInput)?);
                candidate = candidate.parent().ok_or(ErrorKind::InvalidInput)?;
            }
            Err(error) => return Err(error),
        }
    };
    for child in missing.into_iter().rev() {
        dir = dir.child(child, true, true)?;
    }
    Ok(dir)
}

fn journal(dir: &Directory, create: bool) -> io::Result<Directory> {
    dir.child(OsStr::new(HISTORY), create, true)?
        .child(OsStr::new(FILE), create, true)
}

fn patch(text: &str, name: &str, val: impl serde::Serialize) -> io::Result<String> {
    let encoded = serde_json::to_string(&val)?;
    object(text)?
        .set(name, Some(&encoded))
        .map_err(|_| ErrorKind::InvalidData.into())
}

fn render_clock(
    text: &str,
    value: &LanguageConfigFile,
    target: Option<&str>,
) -> io::Result<String> {
    let mut out = text.to_owned();
    if value.clock_sync_system_tz != target.is_none() {
        out = patch(&out, "clock_sync_system_tz", target.is_none())?;
    }
    // Synchronizing leaves the last custom selection intact.
    if let Some(tz) = target
        && value.clock_timezone != tz
    {
        out = patch(&out, "clock_timezone", tz)?;
    }
    Ok(out)
}

/// Reconstruct the *forward* patch before offering a historical undo. A
/// replaced receipt must never turn this small editor into an arbitrary
/// whole-file writer, even when both payloads are individually valid JSON.
fn undo_values(
    receipt: &Receipt,
    current: &str,
    now: &LanguageConfigFile,
) -> Option<LanguageConfigFile> {
    let before = receipt.original().unwrap_or(EMPTY);
    if before.len() > LIMIT || before == current {
        return None;
    }
    let previous = parse(before).ok()?;
    let rendered = if previous.ui_language != now.ui_language {
        let locale = UiLocale::try_from_code(&now.ui_language)?;
        patch(before, "ui_language", locale.as_code()).ok()?
    } else {
        let zone = (!now.clock_sync_system_tz).then_some(now.clock_timezone.as_str());
        render_clock(before, &previous, zone).ok()?
    };
    (current == rendered).then_some(previous)
}

/// A checked snapshot, never the fallback projection used at startup. No
/// Debug/serialization: unrelated fields may contain user-provided data.
#[derive(Clone)]
pub struct LanguageDocument {
    root: PathBuf,
    file: Option<Snapshot>,
    values: LanguageConfigFile,
    undo: Option<(Receipt, LanguageConfigFile)>,
}

impl LanguageDocument {
    pub fn open() -> io::Result<Self> {
        Self::open_in(&crate::state_root_dir())
    }

    /// Root is the trusted XDG state directory. Missing documents are
    /// represented in memory without creating a file or journal on a read.
    pub fn open_in(root: &Path) -> io::Result<Self> {
        let uid = effective_uid();
        let dir = match Directory::open(root, uid) {
            Ok(dir) => dir,
            Err(error)
                if error.kind() == ErrorKind::NotFound
                    && root.file_name() == Some(OsStr::new("niridesk")) =>
            {
                return Ok(Self {
                    root: root.to_owned(),
                    file: None,
                    values: LanguageConfigFile::default(),
                    undo: None,
                });
            }
            Err(error) => return Err(error),
        };
        let file = dir.read(OsStr::new(FILE), LIMIT)?;
        let text = raw(file.as_ref())?.unwrap_or(EMPTY);
        let values = parse(text)?;
        let scope = proof::scope_key(FILE, &root.join(FILE));
        let base = proof::version(&scope, file.as_ref());
        // A missing or broken journal should not prevent a read-only reload.
        // History::begin checks its contents again before any publication.
        let undo = journal(&dir, false)
            .ok()
            .and_then(|j| history::latest(&j, &scope, uid, &base).ok().flatten())
            .and_then(|r| undo_values(&r, text, &values).map(|v| (r, v)));
        dir.verify()?;
        Ok(Self {
            root: root.to_owned(),
            file,
            values,
            undo,
        })
    }

    pub fn values(&self) -> &LanguageConfigFile {
        &self.values
    }

    pub fn undo_preview(&self) -> Option<&LanguageConfigFile> {
        self.undo.as_ref().map(|entry| &entry.1)
    }

    /// Check the displayed value as well as the exact document version:
    /// the former detects edits between display and worker start, the latter
    /// guards the read/replace window. Already committed requests do not
    /// consume the previous receipt or rewrite user formatting.
    pub fn set_locale(&self, expected: UiLocale, target: UiLocale) -> io::Result<Self> {
        let current = UiLocale::from_code(&self.values.ui_language);
        if current == target {
            return self.unchanged();
        }
        if current != expected {
            return Err(ErrorKind::AlreadyExists.into());
        }
        let original = raw(self.file.as_ref())?.unwrap_or(EMPTY);
        let next = patch(original, "ui_language", target.as_code())?;
        self.publish(Some(&next), None)
    }

    /// None means follow the system. Reject controls before trimming ASCII
    /// spaces. An invalid manual zone can always be repaired by choosing sync.
    pub fn set_clock(&self, expected: Option<&str>, target: Option<&str>) -> io::Result<Self> {
        self.set_clock_with(expected, target, is_valid_iana_timezone)
    }

    fn set_clock_with(
        &self,
        expected: Option<&str>,
        target: Option<&str>,
        installed: impl Fn(&str) -> bool,
    ) -> io::Result<Self> {
        if target.is_some_and(|zone| !installed(zone)) {
            return Err(ErrorKind::InvalidInput.into());
        }
        let stored = self.values.clock_timezone.trim_matches(' ');
        let current = (!self.values.clock_sync_system_tz && installed(stored)).then_some(stored);
        let target = target.map(|s| s.trim_matches(' '));
        if current == target && self.values.clock_sync_system_tz == target.is_none() {
            return self.unchanged();
        }
        if current != expected {
            return Err(ErrorKind::AlreadyExists.into());
        }
        let original = raw(self.file.as_ref())?.unwrap_or(EMPTY);
        let next = render_clock(original, &self.values, target)?;
        self.publish(Some(&next), None)
    }

    pub fn undo(&self) -> io::Result<Self> {
        let (receipt, _) = self.undo.as_ref().ok_or(ErrorKind::NotFound)?;
        self.publish(receipt.original(), Some(receipt))
    }

    fn unchanged(&self) -> io::Result<Self> {
        let latest = Self::open_in(&self.root)?;
        if latest.file != self.file {
            return Err(ErrorKind::AlreadyExists.into());
        }
        Ok(latest)
    }

    fn publish(&self, next: Option<&str>, undo: Option<&Receipt>) -> io::Result<Self> {
        if let Some(text) = next {
            if text.len() > LIMIT {
                return Err(ErrorKind::FileTooLarge.into());
            }
            parse(text)?;
        }
        let name = OsStr::new(FILE);
        let uid = effective_uid();
        let dir = if self.file.is_none() && undo.is_none() {
            writable_root(&self.root, uid)?
        } else {
            Directory::open(&self.root, uid)?
        };
        let scope = proof::scope_key(FILE, &self.root.join(FILE));
        let base = proof::version(&scope, self.file.as_ref());
        let store = journal(&dir, undo.is_none())?;
        let history = History::begin(&store, &scope, uid, &base)?;
        let lock = dir.lock()?;
        if dir.read(name, LIMIT)? != self.file {
            return Err(ErrorKind::AlreadyExists.into());
        }
        let (op, nonce) = if let Some(receipt) = undo {
            if history.undo(receipt.nonce())? != receipt {
                return Err(ErrorKind::AlreadyExists.into());
            }
            (Operation::Undo, receipt.nonce().to_owned())
        } else {
            (Operation::Save, proof::new_nonce()?)
        };
        let prepared = history.prepare(op, &nonce, raw(self.file.as_ref())?)?;
        let mode = self.file.as_ref().map_or(0o600, |file| file.stamp.mode);
        let installed = lock.replace(
            name,
            LIMIT,
            self.file.as_ref(),
            next.map(|s| (s.as_bytes(), mode)),
            |image| prepared.complete(&proof::version(&scope, image)),
        )?;
        let verified = Self::open_in(&self.root)?;
        if verified.file != installed
            || raw(verified.file.as_ref())? != next
            || (undo.is_none() && verified.undo.as_ref().is_none_or(|r| r.0.nonce() != nonce))
        {
            return Err(ErrorKind::InvalidData.into());
        }
        Ok(verified)
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
