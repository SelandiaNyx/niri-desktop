//! New-file-only support exports. Pin an existing, caller-owned directory
//! before any probe. The final name is never opened when occupied, and a
//! concurrent creator wins the no-replace rename. No directory is created,
//! chmodded or silently redirected on behalf of a diagnostic request.

use std::ffi::OsString;
use std::io;
use std::path::{Component, Path, PathBuf};

use niridesk_design::tr;
use niridesk_fs::transaction::{Directory, Stamp};
use niridesk_ipc::UiLocale;
use serde::Serialize;

use crate::cli::is_bidi_format_char;

pub(super) const LIMIT: usize = 4 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Issue {
    InvalidName,
    Folder,
    Occupied,
    Changed,
    Prepare,
    Unverified,
}

impl Issue {
    pub(super) fn message(self, loc: UiLocale) -> &'static str {
        match self {
            Self::InvalidName => tr(
                loc,
                "请为诊断包选择有效的新文件名。",
                "Choose a valid new file name for the report.",
            ),
            Self::Folder => tr(
                loc,
                "请选择已有的个人目录，避开符号链接和共享写入目录。",
                "Choose an existing folder you own, without symlinks or shared write access.",
            ),
            Self::Occupied => tr(
                loc,
                "该名称已被占用。请选择新文件名。",
                "That name is already taken. Choose a new file name.",
            ),
            Self::Changed => tr(
                loc,
                "保存目录已变化。请重新选择。",
                "The destination folder changed. Choose it again.",
            ),
            Self::Prepare => tr(
                loc,
                "无法准备诊断摘要。",
                "Could not prepare the diagnostic summary.",
            ),
            Self::Unverified => tr(
                loc,
                "未能确认写入结果。请检查目标目录后再试。",
                "The export could not be verified. Check the folder before trying again.",
            ),
        }
    }
}

pub(super) struct Target {
    dir: Directory,
    name: OsString,
    pub path: String,
}

/// Only the local Studio receipt needs the stamp. No file identity or
/// timestamp from the user's machine is included in the archive.
#[derive(Serialize)]
pub(super) struct Receipt {
    dev: u64,
    ino: u64,
    mtime: (i64, i64),
    ctime: (i64, i64),
}

impl From<Stamp> for Receipt {
    fn from(stamp: Stamp) -> Self {
        Self {
            dev: stamp.dev,
            ino: stamp.ino,
            mtime: stamp.mtime,
            ctime: stamp.ctime,
        }
    }
}

fn occupied(error: io::Error, otherwise: Issue) -> Issue {
    if error.kind() == io::ErrorKind::AlreadyExists {
        Issue::Occupied
    } else if error.raw_os_error() == Some(libc::ENAMETOOLONG) {
        Issue::InvalidName
    } else {
        otherwise
    }
}

impl Target {
    pub(super) fn select(path: &Path, expected: Option<(u64, u64)>) -> Result<Self, Issue> {
        let raw = path.to_str().ok_or(Issue::InvalidName)?;
        if raw.is_empty()
            || raw.ends_with('/')
            || raw.ends_with("/.")
            || raw.chars().any(|ch| {
                ch.is_control() || is_bidi_format_char(ch) || matches!(ch, '\u{2028}' | '\u{2029}')
            })
            || path.components().any(|part| part == Component::ParentDir)
            || (expected.is_some() && !path.is_absolute())
        {
            return Err(Issue::InvalidName);
        }
        let name = path.file_name().ok_or(Issue::InvalidName)?.to_owned();
        let parent = path.parent().ok_or(Issue::InvalidName)?;
        let folder: PathBuf = if parent.is_absolute() {
            parent.to_owned()
        } else {
            std::env::current_dir()
                .map_err(|_| Issue::Folder)?
                .join(parent)
        };
        let dir =
            Directory::open(&folder, niridesk_fs::effective_uid()).map_err(|_| Issue::Folder)?;
        if let Some(identity) = expected
            && dir.identity().map_err(|_| Issue::Folder)? != identity
        {
            return Err(Issue::Changed);
        }
        dir.require_absent(&name)
            .map_err(|e| occupied(e, Issue::Folder))?;
        Ok(Self {
            dir,
            name,
            path: raw.to_owned(),
        })
    }

    pub(super) fn publish(self, bytes: &[u8]) -> Result<Receipt, Issue> {
        let lock = self.dir.lock().map_err(|_| Issue::Changed)?;
        self.dir.verify().map_err(|_| Issue::Changed)?;
        self.dir
            .require_absent(&self.name)
            .map_err(|e| occupied(e, Issue::Folder))?;
        // None means no existing file is authorized. The transaction
        // verifies the staged inode, mode and bytes again after fsync.
        let installed = lock
            .replace(&self.name, LIMIT, None, Some((bytes, 0o600)), |_| Ok(()))
            .map_err(|e| occupied(e, Issue::Unverified))?
            .ok_or(Issue::Unverified)?;
        if installed.data != bytes || installed.stamp.mode != 0o600 {
            return Err(Issue::Unverified);
        }
        Ok(installed.stamp.into())
    }
}
