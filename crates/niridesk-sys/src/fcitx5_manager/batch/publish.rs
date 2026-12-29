//! Commit one review under the same directory locks used by the raw editor
//! and theme writer. Each nested CAS can still unwind while the next runs.
//! A disputed rollback leaves a visible recovery record, never a blind copy.

use super::*;
use crate::fs_safe::transaction::Lock;
use crate::system_ops::create_config_backup_bytes;
use history::{Item, Record, Writer, version};
use niridesk_config::proof;

struct Held<'a> {
    dir: &'a Directory,
    lock: Lock<'a>,
    id: (u64, u64),
}
type Locks<'a> = BTreeMap<&'static str, Held<'a>>;

impl Fcitx5Review {
    pub(in crate::fcitx5_manager) fn commit(&self) -> Result<()> {
        self.publish(|_| Ok(()))
    }

    /// The test hook only runs inside the rollback window. It has no path
    /// or process inputs in production.
    pub(super) fn publish(&self, mut on_step: impl FnMut(Slot) -> io::Result<()>) -> Result<()> {
        if self.operation == Action::Save && self.proposals.is_empty() {
            return Ok(());
        }
        self.require_inactive_profile()?;
        let base = &self.snapshot.0;
        let prior = self.snapshot.ledger()?;
        let dir = history::folder(&base.root, &base.backups, true)?.ok_or(Problem::History)?;
        let lock = dir.lock()?;
        let current = history::Ledger::load(&base.root, &base.backups)?;
        if current.raw != prior.raw
            || current.parent != Some(dir.identity()?)
            || (prior.parent.is_some() && current.parent != prior.parent)
        {
            return Err(Problem::Changed);
        }
        // Acquire each distinct parent once. A pending recovery checks even
        // the slots known not to have been installed when the process died.
        let mut dirs = BTreeMap::new();
        for &slot in &self.checked {
            if Image::read(&base.root, slot)? != *self.snapshot.image(slot)? {
                return Err(Problem::Changed);
            }
        }
        for parent in self
            .checked
            .iter()
            .map(|slot| slot.parent())
            .collect::<BTreeSet<_>>()
        {
            let target = directory(&base.root.join(parent), true)?.ok_or(Problem::Unsafe)?;
            dirs.insert(parent, target);
        }
        let mut locks = Locks::new();
        for (&name, dir) in &dirs {
            locks.insert(
                name,
                Held {
                    dir,
                    lock: dir.lock()?,
                    id: dir.identity()?,
                },
            );
        }
        self.verify(&locks, &BTreeMap::new())?;
        let mut writer = current.begin(&lock);
        if self.operation == Action::Keep
            || (self.operation == Action::Recover && self.proposals.is_empty())
        {
            return writer.finish(self.operation).map_err(|_| Problem::History);
        }

        let backup_root = directory(&base.backups, false)?.ok_or(Problem::History)?;
        backup_root.require_private()?;
        for slot in self.files() {
            if let Some(file) = self.snapshot.image(slot)?.file.as_ref() {
                // All known IDs contain only ASCII letters, dots and dashes.
                // The legacy .bak API must not repair a public directory.
                let subdir = slot.backup_id().replace('.', "_");
                backup_root.child(subdir.as_ref(), true, true)?;
                create_config_backup_bytes(&base.backups, slot.backup_id(), &file.data)
                    .map_err(|_| Problem::History)?;
            }
        }
        // Backing up can take time. Revalidate once more before committing
        // any bytes to avoid applying a reviewed draft to a newer baseline.
        self.verify(&locks, &BTreeMap::new())?;
        self.require_inactive_profile()?;
        if self.operation != Action::Recover {
            writer
                .prepare(self.record(&locks)?)
                .map_err(|_| Problem::History)?;
        }
        let mut published = BTreeMap::new();
        let mut slots: Vec<_> = self.files().collect();
        if self.cloud_recipient()?.is_some() {
            // After an interruption the enabled switch must not point to
            // the previous (unconfirmed) provider even briefly on disk.
            slots.sort_by_key(|slot| *slot != Slot::CloudPinyin);
        }
        let result = self.publish_next(&locks, &mut writer, &slots, &mut published, &mut on_step);
        if let Err(error) = result {
            let restored = self.restored(&locks).ok_or(Problem::Partial)?;
            writer
                .restore(prior, &restored)
                .map_err(|_| Problem::Partial)?;
            return Err(match error.kind() {
                io::ErrorKind::AlreadyExists => Problem::Changed,
                io::ErrorKind::WouldBlock => Problem::Busy,
                io::ErrorKind::PermissionDenied => Problem::Unsafe,
                _ => Problem::Write,
            });
        }
        // Keep the prepared record until all nested publishers have checked
        // their displaced inodes and the exact installed versions are known.
        self.verify(&locks, &published)
            .map_err(|_| Problem::Partial)?;
        self.require_inactive_profile()
            .map_err(|_| Problem::Partial)?;
        writer
            .finish(self.operation)
            .map_err(|_| Problem::Partial)?;
        self.verify(&locks, &published)
            .map_err(|_| Problem::Partial)
    }

    fn require_inactive_profile(&self) -> Result<()> {
        if self.operation != Action::Keep && self.proposals.contains_key(&Slot::Profile) {
            self.snapshot.0.runtime.activity().require_stopped()?;
        }
        Ok(())
    }

    fn record(&self, locks: &Locks<'_>) -> Result<Record> {
        let mut items = Vec::new();
        for slot in self.files() {
            let image = self.snapshot.image(slot)?;
            items.push(Item {
                slot,
                original: image.text()?.map(String::from),
                mode: image.file.as_ref().map_or(0o600, |file| file.stamp.mode),
                base: version(slot, locks[slot.parent()].id, image.file.as_ref()),
                desired: proof::content(slot.relative(), self.after(slot)),
                installed: None,
            });
        }
        Ok(Record {
            nonce: proof::new_nonce()?,
            items,
        })
    }

    fn verify(
        &self,
        locks: &Locks<'_>,
        published: &BTreeMap<Slot, Option<Snapshot>>,
    ) -> Result<()> {
        for held in locks.values() {
            held.dir.verify()?;
        }
        for &slot in &self.checked {
            let held = &locks[slot.parent()];
            let image = self.snapshot.image(slot)?;
            let expected = published.get(&slot).unwrap_or(&image.file);
            if image.parent.is_some_and(|id| id != held.id)
                || held.dir.read(slot.leaf(), LIMIT)?.as_ref() != expected.as_ref()
            {
                return Err(Problem::Changed);
            }
        }
        Ok(())
    }

    fn publish_next(
        &self,
        locks: &Locks<'_>,
        writer: &mut Writer<'_>,
        slots: &[Slot],
        published: &mut BTreeMap<Slot, Option<Snapshot>>,
        on_step: &mut impl FnMut(Slot) -> io::Result<()>,
    ) -> io::Result<()> {
        let Some((&slot, next)) = slots.split_first() else {
            self.require_inactive_profile()
                .map_err(|_| io::ErrorKind::AlreadyExists)?;
            return self
                .verify(locks, published)
                .map_err(|_| io::ErrorKind::AlreadyExists.into());
        };
        if slot == Slot::Profile {
            self.require_inactive_profile()
                .map_err(|_| io::ErrorKind::AlreadyExists)?;
        }
        let held = &locks[slot.parent()];
        let image = self
            .snapshot
            .image(slot)
            .map_err(|_| io::ErrorKind::InvalidData)?;
        let mode = self
            .snapshot
            .restore_mode(self.operation, slot)
            .unwrap_or_else(|| image.file.as_ref().map_or(0o600, |f| f.stamp.mode));
        let desired = self.after(slot).map(|s| (s.as_bytes(), mode));
        held.lock.replace(
            slot.leaf(),
            LIMIT,
            image.file.as_ref(),
            desired,
            |installed| {
                writer.advance(
                    slot,
                    version(slot, held.id, installed),
                    self.operation == Action::Recover,
                )?;
                published.insert(slot, installed.cloned());
                on_step(slot)?;
                self.publish_next(locks, writer, next, published, on_step)
            },
        )?;
        Ok(())
    }

    fn restored(&self, locks: &Locks<'_>) -> Option<BTreeMap<Slot, (String, String)>> {
        let mut stamps = BTreeMap::new();
        for slot in self.files() {
            let held = &locks[slot.parent()];
            held.dir.verify().ok()?;
            let current = held.dir.read(slot.leaf(), LIMIT).ok()?;
            let before = self.snapshot.image(slot).ok()?;
            match (current, &before.file) {
                (None, None) => (),
                (Some(mut now), Some(old)) => {
                    // A rename back necessarily changes ctime. No other
                    // metadata or byte difference qualifies as a rollback.
                    let stamp = version(slot, held.id, Some(&now));
                    now.stamp.ctime = old.stamp.ctime;
                    if &now != old {
                        return None;
                    }
                    stamps.insert(slot, (version(slot, held.id, Some(old)), stamp));
                }
                _ => return None,
            }
        }
        Some(stamps)
    }
}
