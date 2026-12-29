//! Private scene receipts. Only typed observations, immutable file revisions
//! and the owning Shell session are persisted. An interrupted command stays
//! pending and can never authorize an inverse by matching its value alone.
//! Read-only inspection creates neither the state root nor a journal.

use super::{changed, profiles};
use crate::fs_safe::{
    effective_uid,
    transaction::{Directory, Snapshot},
};
use crate::managed_file::{DirectoryLock, open_dir, same_dir};
use crate::preference_document::writable_root;
use niridesk_config::{
    history::History,
    proof::{self, Operation},
};
use niridesk_ipc::{SceneAwake, ScenePart, SceneParts, SceneProfile, SceneSettings};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsStr,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
};

const NAME: &str = "desktop-mode-snapshot-v2.json";
const LEGACY: &str = "desktop-mode-snapshot.json";
const LIMIT: usize = 32 * 1024;
const HISTORY: &str = "preference-history";
const LEASE: &str = "desktop-mode-lease";

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Entry {
    pub profile: SceneProfile,
    // Manual/API changes invalidate just that volatile field, even when
    // the user later toggles back to exactly the scene's projected value.
    pub quiet_generation: u64,
    pub rail_generation: u64,
    pub session: Option<[u8; 32]>,
    pub before: SceneSettings,
    pub after: SceneSettings,
    pub started: SceneParts,
    pub finished: SceneParts,
    pub receipt: [Option<[u8; 32]>; 6],
    pub settled: bool,
}

impl Entry {
    fn valid(self) -> bool {
        if self.after != profiles::target(self.profile, self.before, self.session.is_none())
            || self
                .before
                .night
                .is_some_and(|n| !(2500..=6500).contains(&n.kelvin))
            || self.settled && self.started != self.finished
        {
            return false;
        }
        for part in ScenePart::ALL {
            let transient = matches!(part, ScenePart::Quiet | ScenePart::Rail | ScenePart::Awake);
            let started = self.started.contains(part);
            let finished = self.finished.contains(part);
            if finished && !started
                || self.receipt[part as usize].is_some() != (finished && !transient)
            {
                return false;
            }
            if !started {
                continue;
            }
            if !self.before.known(part)
                || !self.after.known(part)
                || self.before.agrees(self.after, part)
                || (transient && self.session.is_none())
                || (part == ScenePart::Awake
                    && (self.before.awake != Some(SceneAwake::Available)
                        || self.after.awake != Some(SceneAwake::Scene)))
                || (part == ScenePart::Performance
                    && self.before.power.and_then(|p| p.profile).is_some()
                        != self.session.is_some())
            {
                return false;
            }
        }
        true
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    version: u8,
    entry: Option<Entry>,
}

fn invalid() -> io::Error {
    ErrorKind::InvalidData.into()
}

fn parse(bytes: &[u8]) -> io::Result<Option<Entry>> {
    let rec: Record = serde_json::from_slice(bytes).map_err(|_| invalid())?;
    // This is a machine-owned receipt, not a public configuration file.
    // Unknown/duplicated nested fields or hand edits must remain untouched.
    if rec.version != 2
        || rec.entry.is_some_and(|e| !e.valid())
        || serde_json::to_vec(&rec).map_err(|_| invalid())? != bytes
    {
        return Err(invalid());
    }
    Ok(rec.entry)
}

pub(super) struct Journal {
    root: PathBuf,
    root_id: Option<(u64, u64)>,
    snapshot: Option<Snapshot>,
    pub entry: Option<Entry>,
    pub legacy: bool,
}

impl Journal {
    pub fn read(root: &Path) -> io::Result<Self> {
        let dir = match Directory::open(root, effective_uid()) {
            Ok(dir) => dir,
            Err(e)
                if e.kind() == ErrorKind::NotFound
                    && root.file_name() == Some(OsStr::new("niridesk")) =>
            {
                return Ok(Self {
                    root: root.to_owned(),
                    root_id: None,
                    snapshot: None,
                    entry: None,
                    legacy: false,
                });
            }
            Err(e) => return Err(e),
        };
        let snapshot = dir.read(OsStr::new(NAME), LIMIT)?;
        let entry = if let Some(image) = &snapshot {
            if image.stamp.mode != 0o600 {
                return Err(invalid());
            }
            parse(&image.data)?
        } else {
            None
        };
        // Never parse, migrate, delete or trust the old unrestricted command
        // snapshot. Its presence is solely for a one-way status notice.
        let legacy = !matches!(dir.read(OsStr::new(LEGACY), LIMIT), Ok(None));
        Ok(Self {
            root: root.to_owned(),
            root_id: Some(dir.identity()?),
            snapshot,
            entry,
            legacy,
        })
    }

    pub fn same(&self, other: &Self) -> bool {
        self.root_id == other.root_id
            && self.snapshot == other.snapshot
            && self.root == other.root
            && self.legacy == other.legacy
    }

    pub fn was_absent(&self) -> bool {
        self.root_id.is_none()
    }

    pub fn bind_first_edit(&self) -> io::Result<()> {
        let dir = Directory::open(&self.root, effective_uid())?;
        if Some(dir.identity()?) != self.root_id {
            return Err(changed());
        }
        for name in ["night-light.json", "appearance.json", "performance.json"] {
            if dir.read(OsStr::new(name), LIMIT)?.is_some() {
                return Err(changed());
            }
        }
        Ok(())
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn lease_path(&self) -> PathBuf {
        self.root.join(HISTORY).join(LEASE)
    }

    /// Keep only a separate, nonblocking scene lease across live callbacks.
    /// The preference file and state root locks are held for single CAS writes
    /// only. A second Studio instance cannot interleave a new transaction.
    pub fn lease(&mut self) -> io::Result<DirectoryLock> {
        let dir = writable_root(&self.root, effective_uid())?;
        let root_id = dir.identity()?;
        if self.root_id.is_some_and(|id| id != root_id) {
            return Err(changed());
        }
        self.root_id = Some(root_id);
        let scope =
            dir.child(OsStr::new(HISTORY), true, true)?
                .child(OsStr::new(LEASE), true, true)?;
        let lock = DirectoryLock::acquire(open_dir(&self.lease_path())?)?;
        use std::os::unix::fs::MetadataExt;
        let m = lock.metadata()?;
        if scope.identity()? != (m.dev(), m.ino()) || !self.same(&Self::read(&self.root)?) {
            return Err(changed());
        }
        Ok(lock)
    }

    pub fn check(&self, lease: &DirectoryLock) -> io::Result<()> {
        if !same_dir(lease, &self.lease_path())? || !self.same(&Self::read(&self.root)?) {
            return Err(changed());
        }
        Ok(())
    }

    pub fn save(&mut self, lease: &DirectoryLock, entry: Option<Entry>) -> io::Result<()> {
        let text = serde_json::to_string(&Record { version: 2, entry }).map_err(|_| invalid())?;
        parse(text.as_bytes())?;
        let uid = effective_uid();
        let dir = Directory::open(&self.root, uid)?;
        if Some(dir.identity()?) != self.root_id {
            return Err(changed());
        }
        let scope = proof::scope_key(NAME, &self.root.join(NAME));
        let store =
            dir.child(OsStr::new(HISTORY), true, true)?
                .child(OsStr::new(NAME), true, true)?;
        let base = proof::version(&scope, self.snapshot.as_ref());
        let history = History::begin(&store, &scope, uid, &base)?;
        let lock = dir.lock()?;
        self.check(lease)?;
        let old = self
            .snapshot
            .as_ref()
            .map(|s| std::str::from_utf8(&s.data))
            .transpose()
            .map_err(|_| invalid())?;
        let nonce = proof::new_nonce()?;
        let prepared = history.prepare(Operation::Save, &nonce, old)?;
        let installed = lock.replace(
            OsStr::new(NAME),
            LIMIT,
            self.snapshot.as_ref(),
            Some((text.as_bytes(), 0o600)),
            |image| prepared.complete(&proof::version(&scope, image)),
        )?;
        let checked = Self::read(&self.root)?;
        if checked.root_id != self.root_id
            || checked.snapshot != installed
            || checked.entry != entry
        {
            return Err(changed());
        }
        *self = checked;
        Ok(())
    }
}
