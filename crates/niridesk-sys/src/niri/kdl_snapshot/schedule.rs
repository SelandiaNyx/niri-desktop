//! Runs one local schedule slot under the archive lock. A successful run
//! never touches legacy, manual, before-restore, deleted or foreign records.
//! No active configuration, compositor or global timer is modified here.

use super::{
    archive::{self, Archive, Store},
    calendar::Window,
    capture::Capture,
    manager::{NiriSnapshotManager, invalid},
};
use crate::{
    SnapshotSchedule, SnapshotScheduleDocument,
    fs_safe::{effective_uid, transaction::Directory},
};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsStr,
    io::{self, ErrorKind},
    path::Path,
};

const CHECKPOINT: &str = "last-schedule.json";
const LIMIT: usize = 1024;

// Keep a durable civil slot independent of the archives. Without this, a
// restart after 'Keep' or 'Delete' could immediately recreate a copy, or
// back up an edit made *after* an unchanged slot had already been skipped.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Completed {
    scope: String,
    slot: i64,
    checked_at: i64,
    saved: bool,
}

impl Completed {
    fn decode(data: &[u8]) -> io::Result<Self> {
        let row: Self = serde_json::from_slice(data)?;
        if row.slot < 0 || row.checked_at < 0 || !niridesk_config::proof::is_token(&row.scope) {
            return Err(invalid());
        }
        Ok(row)
    }
}

fn expired(plan: SnapshotSchedule, rank: usize, created_ms: u64, now_ms: u64) -> bool {
    // Age may prune outdated history but never the sole recovery point.
    rank > 0
        && (rank >= usize::from(plan.keep)
            || (plan.max_days > 0
                && now_ms.saturating_sub(created_ms) > u64::from(plan.max_days) * 86_400_000))
}

fn same(record: &Archive, source: &Capture) -> bool {
    record.links == source.links
        && record.files.len() == source.files.len()
        && source.files.iter().all(|(name, file)| {
            record
                .files
                .get(name)
                .and_then(|item| item.text.as_deref())
                .map(str::as_bytes)
                == Some(file.data.as_slice())
        })
}

impl NiriSnapshotManager {
    pub(super) fn state_root(&self) -> io::Result<&Path> {
        self.snapshots_root
            .parent()
            .filter(|p| p.is_absolute())
            .ok_or_else(invalid)
    }

    pub fn schedule_document(&self) -> io::Result<SnapshotScheduleDocument> {
        SnapshotScheduleDocument::open_in(self.state_root()?)
    }

    /// Last checked Unix time and whether this run produced a new archive.
    /// Missing or unrelated checkpoints have no bearing on manual recovery.
    pub fn last_schedule_run(&self) -> io::Result<Option<(i64, bool)>> {
        let store = match Store::open(self) {
            Ok(store) => store,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let Some(image) = store.dir.read(OsStr::new(CHECKPOINT), LIMIT)? else {
            return Ok(None);
        };
        let last = Completed::decode(&image.data)?;
        store.verify()?;
        Ok((last.scope == self.installation()?.1).then_some((last.checked_at, last.saved)))
    }

    /// Called at login, on policy changes and by the one-shot real-time
    /// timer. A long absence only catches up the most recent missed slot.
    pub(super) fn service_at(&self, at: i64) -> io::Result<Option<i64>> {
        let doc = self.schedule_document()?;
        let Some(window) = doc.values().window(at)? else {
            return Ok(None);
        };
        if doc.enabled_after().is_some_and(|start| start < window.last) {
            self.run_slot(&doc, &window, at)?;
        }
        Ok(Some(window.next))
    }

    fn run_slot(&self, doc: &SnapshotScheduleDocument, window: &Window, at: i64) -> io::Result<()> {
        let state = self.state_root()?;
        doc.ensure_current(state)?;
        let destination = archive::destination(&self.snapshots_root)?;
        let store = Store::create(self, &destination)?;
        let lock = store.dir.lock()?;
        let marker = OsStr::new(CHECKPOINT);
        let previous = store.dir.read(marker, LIMIT)?;
        let (_, scope) = self.installation()?;
        if let Some(image) = &previous {
            let last = Completed::decode(&image.data)?;
            // A wall clock correction must never evict newer archives.
            if last.scope == scope && (last.slot == window.key || last.checked_at >= window.last) {
                return Ok(());
            }
        }
        let source = Capture::live(self)?;
        if source.scope != scope {
            return Err(super::manager::changed());
        }
        let index = self.backups()?;
        if index.local_incomplete {
            return Err(invalid());
        }
        let rows = index
            .entries
            .iter()
            .filter(|row| {
                !row.removed()
                    && row
                        .scheduled
                        .as_ref()
                        .is_some_and(|(_, owner)| *owner == scope)
            })
            .collect::<Vec<_>>();
        let plan = doc.values();
        let newest = rows
            .first()
            .map(|row| store.exact(row).map(|pair| pair.0))
            .transpose()?;
        // A crash can occur after installing the file but before writing
        // the checkpoint. In this case finish rotation without a second copy.
        let committed = newest
            .as_ref()
            .is_some_and(|row| row.scheduled == Some(window.key));
        let write = !committed
            && !(plan.changes_only && newest.as_ref().is_some_and(|row| same(row, &source)));
        let now = u64::try_from(at)
            .map_err(|_| invalid())?
            .saturating_mul(1000);
        if newest
            .as_ref()
            .is_some_and(|row| row.created / 1000 > now / 1000)
        {
            return Err(invalid());
        }
        // Keep the preference lock only for publication/rotation, never
        // during indexing. No preference writer acquires an archive lock.
        let state_dir = Directory::open(state, effective_uid())?;
        let _policy_guard = state_dir.lock()?;
        let verify = || {
            store.verify()?;
            doc.ensure_current(state)
        };
        verify()?;
        source.verify(self)?;
        let mut keep_proof = None;
        if write {
            let mut record = Archive::manual(&source, "")?;
            record.scheduled = Some(window.key);
            if !index.fits_scheduled(record.bytes()?.len()) {
                return Err(ErrorKind::FileTooLarge.into());
            }
            let image = store.write(&lock, &record, None, || {
                verify()?;
                source.verify(self)
            })?;
            keep_proof = Some(store.row(&record, &image)?);
        }
        let retained = keep_proof
            .as_ref()
            .or_else(|| rows.first().copied())
            .ok_or_else(invalid)?;
        for (rank, row) in rows.iter().enumerate() {
            if !expired(plan, rank + usize::from(write), row.meta.created_at_ms, now) {
                continue;
            }
            let (record, image) = store.exact(row)?;
            // Recheck the surviving copy, installation and policy immediately
            // before each unlink. A renamed path can never select another file.
            lock.replace(
                OsStr::new(&record.name()),
                archive::RECORD,
                Some(&image),
                None,
                |_| {
                    verify()?;
                    if self.installation()?.1 != scope {
                        return Err(super::manager::changed());
                    }
                    store.reviewed(retained).map(drop)
                },
            )?;
        }
        let bytes = serde_json::to_vec(&Completed {
            scope,
            slot: window.key,
            checked_at: at,
            saved: write || committed,
        })?;
        lock.replace(
            marker,
            LIMIT,
            previous.as_ref(),
            Some((&bytes, 0o600)),
            |_| verify(),
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expiry_never_removes_the_last_copy_even_if_everything_is_old() {
        let mut plan = SnapshotSchedule {
            keep: 3,
            max_days: 1,
            ..SnapshotSchedule::default()
        };
        assert!(!expired(plan, 0, 0, 86_400_001));
        assert!(expired(plan, 1, 0, 86_400_001));
        assert!(!expired(plan, 1, 0, 86_400_000));
        plan.max_days = 0;
        assert!(!expired(plan, 2, 0, u64::MAX));
        assert!(expired(plan, 3, 10, 10));
    }
}
