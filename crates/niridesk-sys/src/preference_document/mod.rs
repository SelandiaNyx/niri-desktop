//! Worker-only storage shared by the appearance, day/night, night light, idle timers, rail and performance
//! editors. Only known files under the trusted NiriDesk state root are accepted.
//! Each file has independent history. Raw JSON stays private to typed editors.
//! This layer never chooses live settings, sends IPC or touches hardware.

mod appearance;
pub use appearance::AppearanceDocument;
pub(crate) mod fields;
mod night;
pub use night::NightLightDocument;
mod schedule;
pub use schedule::{DayNightDocument, DayNightMode, DayNightSettings};
pub(crate) mod defaults;
mod power;
pub use power::{PowerTimer, PowerTimersDocument};
mod layout;
pub use layout::RailLayoutDocument;
mod rail;
pub use rail::{RailPlacement, RailPlacementDocument};
mod recording;
pub use recording::RecordingDocument;
mod snapshots;
pub use snapshots::{SnapshotFrequency, SnapshotSchedule, SnapshotScheduleDocument};
mod storage;
pub(crate) use storage::writable_root;
#[cfg(test)]
mod tests;

use std::{
    io::{self, ErrorKind},
    path::PathBuf,
};

use crate::fs_safe::transaction::Snapshot;
use niridesk_config::{history::Receipt, proof};

const LIMIT: usize = 256 * 1024;
const EMPTY: &str = "{}\n";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum File {
    Appearance,
    DayNight,
    NightLight,
    Performance,
    Power,
    RailPlacement,
    RailLayout,
    Recording,
    Snapshots,
}

impl File {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::DayNight => "day-night-schedule.json",
            Self::Appearance => "appearance.json",
            Self::NightLight => "night-light.json",
            Self::Performance => "performance.json",
            Self::Power => "power.json",
            Self::RailLayout => "rail-layout.json",
            Self::RailPlacement => "rail-placement.json",
            Self::Recording => "screen-recorder.json",
            Self::Snapshots => SnapshotScheduleDocument::FILENAME,
        }
    }
}

// The original text can contain user data and opaque extension records. Do not
// derive Debug/Serialize or pass this object through a daemon command.
#[derive(Clone)]
pub(crate) struct Document {
    root: PathBuf,
    // A byte-identical empty file namespace can still be a different state
    // root. Track a directory that existed when the editor was opened.
    root_id: Option<(u64, u64)>,
    file: File,
    snapshot: Option<Snapshot>,
    text: String,
    undo: Option<Receipt>,
}

impl Document {
    /// Bind a reload to one exact reviewed file under one state root. Owners
    /// remain the filesystem and the existing peer credential checks. This
    /// fingerprint is a freshness check, never a capability or an identity.
    pub(crate) fn revision(&self) -> [u8; 32] {
        let name = self.file.name();
        let scope = proof::scope_key(name, &self.root.join(name));
        let version = proof::version(&scope, self.snapshot.as_ref());
        let mut state = ring::digest::Context::new(&ring::digest::SHA256);
        state.update(version.as_bytes());
        if let Some((dev, ino)) = self.root_id {
            state.update(&dev.to_be_bytes());
            state.update(&ino.to_be_bytes());
        }
        let mut out = [0; 32];
        out.copy_from_slice(state.finish().as_ref());
        out
    }

    pub(crate) fn raw(&self) -> &str {
        &self.text
    }

    pub(crate) fn same_revision(&self, other: &Self) -> bool {
        self.file == other.file
            && self.root == other.root
            && self.root_id == other.root_id
            && self.snapshot == other.snapshot
    }

    pub(crate) fn check_current(&self) -> io::Result<()> {
        let latest = Self::open_in(&self.root, self.file)?;
        if !self.same_revision(&latest) {
            return Err(ErrorKind::AlreadyExists.into());
        }
        Ok(())
    }

    /// Values are already serialized JSON literals. The typed editor also
    /// compares its displayed values before this call. Never implicitly rebase
    /// a stale edit or consume the previous receipt on a no-op.
    pub(crate) fn patch(&self, changes: &[(&str, String)]) -> io::Result<Self> {
        self.patch_if_current(changes, None)
    }

    fn patch_if_current(
        &self,
        changes: &[(&str, String)],
        plan: Option<[u8; 32]>,
    ) -> io::Result<Self> {
        self.verify_schedule(plan)?;
        let next = fields::render(self.file, self.raw(), changes)?;
        if next == self.raw() {
            self.check_current()?;
            return Ok(self.clone());
        }
        self.publish(Some(&next), None, plan)
    }

    /// The absence of an original file is projected as defaults. The receipt
    /// retains the difference and undo actually removes a first creation.
    pub(crate) fn undo_preview(&self) -> Option<&str> {
        self.undo.as_ref().map(|r| r.original().unwrap_or(EMPTY))
    }

    /// A panel must only advertise a reversal for the fields it owns. A newer
    /// receipt from a different panel or an external edit ends that authority.
    /// The undo operation checks the exact nonce and version under both locks.
    pub(crate) fn undo_changes_only(&self, allowed: &[&str]) -> bool {
        self.undo_preview()
            .is_some_and(|original| fields::changes_only(original, self.raw(), allowed))
    }

    pub(crate) fn undo(&self) -> io::Result<Self> {
        let receipt = self.undo.as_ref().ok_or(ErrorKind::NotFound)?;
        self.publish(receipt.original(), Some(receipt), None)
    }
}
