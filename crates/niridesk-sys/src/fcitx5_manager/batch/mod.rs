//! Fixed Fcitx5 documents only. The view owns one immutable read of all targets.
//! A review carries the exact proposed bytes across confirmation; saving never
//! re-renders a stale draft against a newly changed file. No shell or KDL paths.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::{Fcitx5CoreConfig, Fcitx5PinyinConfig, Fcitx5UiConfig, MAX_CONFIG_FILE_BYTES as LIMIT};
use crate::fs_safe::{
    self,
    transaction::{Directory, Snapshot},
};
use crate::system_ops::SystemOpsError;

mod controller;
mod discovery;
mod history;
pub(super) mod pinyin;
mod plan;
mod publish;
mod replay;
pub(super) mod runtime;
mod settings;
#[cfg(test)]
mod tests;
mod theme_notice;
pub(super) mod validation;

pub use history::Fcitx5History;
pub use runtime::{Fcitx5Activity, Fcitx5Reload};
pub use theme_notice::notify_fcitx5_theme_updated;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Fcitx5File {
    Profile,
    Core,
    ClassicUi,
    Pinyin,
    CloudPinyin,
    Electron,
    Chromium,
    Chrome,
}
use Fcitx5File as Slot;

impl Slot {
    const ALL: [Self; 8] = [
        Self::Profile,
        Self::Core,
        Self::ClassicUi,
        Self::Pinyin,
        Self::CloudPinyin,
        Self::Electron,
        Self::Chromium,
        Self::Chrome,
    ];
    pub const FLAGS: [Self; 3] = [Self::Electron, Self::Chromium, Self::Chrome];

    pub fn relative(self) -> &'static str {
        match self {
            Self::Profile => "fcitx5/profile",
            Self::Core => "fcitx5/config",
            Self::ClassicUi => "fcitx5/conf/classicui.conf",
            Self::Pinyin => "fcitx5/conf/pinyin.conf",
            Self::CloudPinyin => "fcitx5/conf/cloudpinyin.conf",
            Self::Electron => "electron-flags.conf",
            Self::Chromium => "chromium-flags.conf",
            Self::Chrome => "chrome-flags.conf",
        }
    }
    fn parent(self) -> &'static str {
        self.relative()
            .rsplit_once('/')
            .map_or("", |(parent, _)| parent)
    }
    fn leaf(self) -> &'static std::ffi::OsStr {
        self.relative()
            .rsplit_once('/')
            .map_or(self.relative(), |(_, name)| name)
            .as_ref()
    }
    fn backup_id(self) -> &'static str {
        match self {
            Self::Profile => "fcitx5.profile",
            Self::Core => "fcitx5.config",
            Self::ClassicUi => "fcitx5.classicui",
            Self::Pinyin => "fcitx5.pinyin",
            Self::CloudPinyin => "fcitx5.cloudpinyin",
            Self::Electron => "fcitx5.electron-flags.conf",
            Self::Chromium => "fcitx5.chromium-flags.conf",
            Self::Chrome => "fcitx5.chrome-flags.conf",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fcitx5Problem {
    Unsafe,
    TooLarge,
    InvalidText,
    InvalidFormat,
    InvalidChoice,
    Unreadable,
    History,
    Interrupted,
    Changed,
    Busy,
    Running,
    UnknownActivity,
    Write,
    Partial,
}
use Fcitx5Problem as Problem;
type Result<T> = std::result::Result<T, Problem>;

impl From<io::Error> for Problem {
    fn from(e: io::Error) -> Self {
        use io::ErrorKind::*;
        match e.kind() {
            PermissionDenied => Self::Unsafe,
            _ if matches!(e.raw_os_error(), Some(libc::ELOOP | libc::ENOTDIR)) => Self::Unsafe,
            FileTooLarge => Self::TooLarge,
            AlreadyExists => Self::Changed,
            WouldBlock => Self::Busy,
            _ => Self::Unreadable,
        }
    }
}
impl From<Problem> for SystemOpsError {
    fn from(error: Problem) -> Self {
        match error {
            Problem::Unsafe => Self::PermissionDenied("untrusted Fcitx5 configuration".into()),
            Problem::Changed => Self::Io(io::ErrorKind::AlreadyExists.into()),
            other => Self::CommandFailed(format!("Fcitx5 configuration: {other:?}")),
        }
    }
}

/// One row interaction on one displayed group. A default selection is
/// independent of list ordering and never changes the inactive first slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fcitx5ProfileAction {
    Add,
    Up,
    Down,
    Default,
    Remove,
}

pub enum Fcitx5Edit {
    Method {
        group: Option<String>,
        id: String,
        action: Fcitx5ProfileAction,
    },
    Profile {
        ims: Vec<String>,
        layout: String,
        default: Option<String>,
    },
    Core(Fcitx5CoreConfig),
    Panel {
        ui: Fcitx5UiConfig,
        page_size: Option<u8>,
    },
    Pinyin(Fcitx5PinyinConfig),
    Electron(bool),
    Ready {
        prefer_rime: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fcitx5Operation {
    Save,
    Undo,
    Recover,
    Keep,
}
use Fcitx5Operation as Action;

#[derive(Clone, PartialEq, Eq)]
struct Image {
    parent: Option<(u64, u64)>,
    file: Option<Snapshot>,
}
impl Image {
    fn text(&self) -> Result<Option<&str>> {
        self.file
            .as_ref()
            .map(|s| std::str::from_utf8(&s.data).map_err(|_| Problem::InvalidText))
            .transpose()
    }
    fn read(root: &Path, slot: Slot) -> Result<Self> {
        let dir = directory(&root.join(slot.parent()), false)?;
        let parent = dir.as_ref().map(Directory::identity).transpose()?;
        let file = dir
            .map(|d| d.read(slot.leaf(), LIMIT))
            .transpose()?
            .flatten();
        let result = Self { parent, file };
        if let Some(text) = result.text()? {
            validation::text(text)?;
        }
        Ok(result)
    }
}

struct Baseline {
    root: PathBuf,
    backups: PathBuf,
    files: [Result<Image>; 8],
    ledger: Result<history::Ledger>,
    runtime: runtime::Monitor,
    activity: Fcitx5Activity,
}

#[derive(Clone)]
pub struct Fcitx5Snapshot(Arc<Baseline>);

pub struct Fcitx5Review {
    snapshot: Fcitx5Snapshot,
    operation: Action,
    checked: BTreeSet<Slot>,
    // Keep includes all disputed paths to detect a second external edit
    // during confirmation, but never writes to a configuration file.
    proposals: BTreeMap<Slot, Option<String>>,
}

impl Fcitx5Snapshot {
    /// Reads configuration and process state. Always dispatch off the GTK thread.
    pub fn open() -> Result<Self> {
        let root = fs_safe::resolve_xdg_dir_strict("XDG_CONFIG_HOME", ".config")?;
        let backups = fs_safe::resolve_xdg_dir_strict("XDG_STATE_HOME", ".local/state")?
            .join("niridesk/config-backups");
        Ok(Self::load(&root, &backups, runtime::Monitor::session()))
    }

    pub(super) fn at(root: &Path, backups: &Path) -> Self {
        Self::load(root, backups, runtime::Monitor::explicit())
    }

    fn load(root: &Path, backups: &Path, runtime: runtime::Monitor) -> Self {
        Self(Arc::new(Baseline {
            root: root.into(),
            backups: backups.into(),
            files: Slot::ALL.map(|slot| Image::read(root, slot)),
            ledger: history::Ledger::load(root, backups),
            activity: runtime.activity(),
            runtime,
        }))
    }

    fn image(&self, slot: Slot) -> Result<&Image> {
        self.0.files[slot as usize].as_ref().map_err(|e| *e)
    }

    pub fn text(&self, slot: Slot) -> Result<Option<&str>> {
        self.image(slot)?.text()
    }
    pub(super) fn root(&self) -> &Path {
        &self.0.root
    }
    pub fn check(&self, slot: Slot) -> Result<()> {
        if let Some(text) = self.text(slot)? {
            validation::existing(slot, text)?;
        }
        Ok(())
    }
    pub fn activity(&self) -> Fcitx5Activity {
        self.0.activity
    }
    fn ledger(&self) -> Result<&history::Ledger> {
        self.0.ledger.as_ref().map_err(|e| *e)
    }
}

impl Fcitx5Review {
    pub fn operation(&self) -> Action {
        self.operation
    }
    pub fn files(&self) -> impl ExactSizeIterator<Item = Slot> + '_ {
        self.proposals.keys().copied()
    }
    pub fn before(&self, slot: Slot) -> Option<&str> {
        self.snapshot.text(slot).ok().flatten()
    }
    pub fn after(&self, slot: Slot) -> Option<&str> {
        self.proposals.get(&slot)?.as_deref()
    }
}

/// Never fix permissions on a pre-existing XDG directory. Missing descendants
/// can be created at commit, anchored at the nearest owned non-symlink directory.
fn directory(path: &Path, create: bool) -> io::Result<Option<Directory>> {
    let mut here = path;
    let mut missing = Vec::new();
    loop {
        match Directory::open(here, fs_safe::effective_uid()) {
            Ok(mut dir) => {
                for name in missing.into_iter().rev() {
                    dir = dir.child(name, true, true)?;
                }
                return Ok(Some(dir));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if !create {
                    return Ok(None);
                }
                if missing.len() >= 64 {
                    return Err(io::ErrorKind::InvalidInput.into());
                }
                missing.push(here.file_name().ok_or(io::ErrorKind::InvalidInput)?);
                here = here.parent().ok_or(io::ErrorKind::InvalidInput)?;
            }
            Err(e) => return Err(e),
        }
    }
}
