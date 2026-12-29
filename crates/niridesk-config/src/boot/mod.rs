//! Shared, read-only Boot Loader Interface evidence and exact default
//! selection contract. Never interpret shell commands, log kernel options,
//! write loader files or authorize using a filename or a display title.
//! Only the separately installed administrator can change an EFI variable.

mod assets;
mod commit;
pub use commit::{backup, decode_backup, publish};
mod entries;
mod firmware;
mod platform;
mod request;
mod volume;

use crate::proof;
pub use entries::{Entry, parse_entry};
pub use request::{Request, VERSION};

pub const BOOTCTL: &str = "/usr/bin/bootctl";
pub const SCOPE: &str = "boot-default-v1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Issue {
    NoEfi,
    UnknownLoader,
    Unsupported,
    Firmware,
    Override,
    Volume,
    Entries,
    Default,
    Unavailable,
    Changed,
}

type Checked<T> = Result<T, Issue>;

/// A display name is never the selection key. An image is valid for a
/// single boot, the active EFI partition, the complete supported menu and
/// the exact value (including absence) of LoaderEntryDefault.
#[derive(Clone, PartialEq, Eq)]
pub struct Image {
    root: String,
    entries: Vec<Entry>,
    selected: String,
    fallback: Option<String>,
    default: Option<String>,
    stamp: Option<String>,
    facts: String,
    assets: Vec<assets::Asset>,
}

impl Image {
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }
    pub fn root(&self) -> &str {
        &self.root
    }
    pub fn selected(&self) -> &str {
        &self.selected
    }
    pub fn saved(&self) -> Option<&str> {
        self.default.as_deref()
    }
    pub fn effective(&self) -> &str {
        self.saved()
            .or(self.fallback.as_deref())
            .unwrap_or_default()
    }
    /// Absence is only a valid inverse when the old configuration matched
    /// one exact, known entry. Missing or unreadable files do not qualify.
    pub fn resolve(&self, value: Option<&str>) -> Option<&Entry> {
        let name = value.or(self.fallback.as_deref())?;
        self.entries.iter().find(|entry| entry.id == name)
    }
    pub fn version(&self) -> String {
        proof::content(&self.goal(self.saved()), self.stamp.as_deref())
    }
    pub fn goal(&self, value: Option<&str>) -> String {
        proof::content(&self.facts, value)
    }
    pub fn confirms(&self, other: &Self, value: Option<&str>) -> bool {
        self.facts == other.facts
            && value == other.saved()
            && self.saved() != value
            && self
                .resolve(value)
                .is_some_and(|entry| entry.id == other.effective())
    }
}

/// Re-read everything in both privilege domains. This routine has no
/// arguments, environment overrides, service activation or command probes.
pub fn observe() -> Checked<Image> {
    platform::observe()
}
