//! One bounded thread set for a scheduling operation. A digest only
//! compares versions of that set. Every read, write and attempted restore
//! independently checks the selected process, thread identity and priority.

use blake2::{Blake2s256, Digest};
use rustix::process::{getpriority_process, setpriority_process};
use std::os::unix::fs::MetadataExt;

use super::{PriorityRequest, VERSION, boot_ms};
use crate::{
    TargetError, ThreadChange,
    threads::{Task, tasks_until},
};

// Leave time for the helper to re-read and restore previously written
// threads before the outer Polkit timeout. Never start another write
// just because some of the approved tasks have already changed.
const RESTORE_MS: u64 = 2_000;

pub(super) struct Snapshot {
    entries: Vec<Entry>,
}

struct Entry {
    task: Task,
    inode: u64,
    previous: i32,
}

impl Entry {
    fn check(&self, request: PriorityRequest, expected: i32) -> Result<(), TargetError> {
        self.task.check(request.target)?;
        if self.task.dir.symlink_metadata()?.ino() != self.inode
            || getpriority_process(Some(self.task.id))? != expected
        {
            return Err(TargetError::Changed);
        }
        Ok(())
    }
}

impl Snapshot {
    pub(super) fn read(request: PriorityRequest, uid: u32, end: u64) -> Result<Self, TargetError> {
        if boot_ms() >= end {
            return Err(TargetError::Changed);
        }
        let target = request.target;
        let _leader = target.checked_handle(uid)?;
        let mut entries = Vec::new();
        for task in tasks_until(target, || boot_ms() >= end)? {
            if boot_ms() >= end {
                return Err(TargetError::Changed);
            }
            let inode = task.dir.symlink_metadata()?.ino();
            let previous = getpriority_process(Some(task.id))?;
            if inode <= 1 || !(-20..=19).contains(&previous) {
                return Err(TargetError::Changed);
            }
            let entry = Entry {
                task,
                inode,
                previous,
            };
            entry.check(request, previous)?;
            entries.push(entry);
        }
        target.checked_handle(uid)?;
        entries.sort_unstable_by_key(|entry| entry.task.id.as_raw_pid());
        if entries.is_empty()
            || entries
                .windows(2)
                .any(|pair| pair[0].task.id == pair[1].task.id)
        {
            return Err(TargetError::Changed);
        }
        if boot_ms() >= end {
            return Err(TargetError::Changed);
        }
        Ok(Self { entries })
    }

    pub(super) fn counts(&self, nice: i32) -> (usize, usize, usize) {
        let changed = self.entries.iter().filter(|e| e.previous != nice).count();
        let raised = self.entries.iter().filter(|e| e.previous > nice).count();
        (self.entries.len(), changed, raised)
    }

    pub(super) fn requires_authorization(&self, nice: i32) -> bool {
        let (_, changed, raised) = self.counts(nice);
        super::authorization_needed(nice, changed, raised)
    }

    /// Fixed-width fields and sorted thread IDs make this the same on
    /// both sides of pkexec without exposing a long process list in argv.
    /// The helper never derives IDs or permission from this value.
    pub(super) fn version(&self, request: PriorityRequest, issued: u64, after: bool) -> [u8; 32] {
        let target = request.target;
        let mut hash = Blake2s256::new();
        hash.update(VERSION.as_bytes());
        hash.update(target.pid.to_le_bytes());
        hash.update(target.uid.to_le_bytes());
        hash.update(target.start_ticks.to_le_bytes());
        hash.update(target.exe_device.to_le_bytes());
        hash.update(target.exe_inode.to_le_bytes());
        hash.update(target.pidfs_id.to_le_bytes());
        hash.update(request.nice.to_le_bytes());
        hash.update(issued.to_le_bytes());
        hash.update((self.entries.len() as u64).to_le_bytes());
        for entry in &self.entries {
            hash.update(entry.task.id.as_raw_pid().to_le_bytes());
            hash.update(entry.task.ticks.to_le_bytes());
            hash.update(entry.inode.to_le_bytes());
            let nice = if after { request.nice } else { entry.previous };
            hash.update(nice.to_le_bytes());
        }
        hash.finalize().into()
    }

    pub(super) fn apply(
        self,
        request: PriorityRequest,
        uid: u32,
        end: u64,
    ) -> Result<ThreadChange, TargetError> {
        let target = request.target;
        let _leader = target.checked_handle(uid)?;
        let mut touched = Vec::new();
        let finish = (|| {
            for entry in &self.entries {
                if entry.previous == request.nice {
                    continue;
                }
                target.checked_handle(uid)?;
                entry.check(request, entry.previous)?;
                if boot_ms().saturating_add(RESTORE_MS) >= end {
                    return Err(TargetError::Changed);
                }
                // Linux takes a numeric TID. Track a successful syscall
                // before readback so failure also restores this thread.
                setpriority_process(Some(entry.task.id), request.nice)?;
                touched.push(entry);
                entry.check(request, request.nice)?;
            }
            let current = Self::read(request, uid, end.saturating_sub(RESTORE_MS))?;
            if current.version(request, 0, false) != self.version(request, 0, true) {
                return Err(TargetError::Changed);
            }
            Ok(ThreadChange {
                updated: touched.len(),
                exited: 0,
            })
        })();
        finish.map_err(|error| self.restore(request, uid, end, &touched, error))
    }

    fn restore(
        &self,
        request: PriorityRequest,
        uid: u32,
        end: u64,
        touched: &[&Entry],
        error: TargetError,
    ) -> TargetError {
        let mut uncertain = 0;
        for (index, entry) in touched.iter().rev().enumerate() {
            if boot_ms() >= end {
                // Do not spend thousands more procfs reads after the last
                // permitted write. Report all unverified entries instead.
                uncertain += touched.len() - index;
                break;
            }
            // Refuse to roll back a replacement, or overwrite a value
            // that another administrator has since changed.
            let restored = (|| {
                request.target.checked_handle(uid)?;
                entry.check(request, request.nice)?;
                if boot_ms() >= end {
                    return Err(TargetError::Changed);
                }
                setpriority_process(Some(entry.task.id), entry.previous)?;
                entry.check(request, entry.previous)
            })();
            if restored.is_err() {
                uncertain += 1;
            }
        }
        if uncertain > 0 {
            TargetError::Partial {
                updated: uncertain,
                total: self.entries.len(),
            }
        } else {
            error
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{identity::active_uid, tests::PrivateChild};

    #[test]
    fn expired_budget_stops_enumeration_and_cannot_start_a_write() {
        let child = PrivateChild::spawn(false);
        let target = child.target();
        let uid = active_uid().unwrap();
        assert!(matches!(
            tasks_until(target, || true),
            Err(TargetError::Changed)
        ));
        let mut request = PriorityRequest::new(target, 19).unwrap();
        let snapshot = Snapshot::read(request, uid, u64::MAX).unwrap();
        let entry = &snapshot.entries[0];
        let id = Some(entry.task.id);
        let original = entry.previous;
        if original == 19 {
            request.nice = 18;
        }
        let end = boot_ms().saturating_add(RESTORE_MS);
        assert!(matches!(
            snapshot.apply(request, uid, end),
            Err(TargetError::Changed)
        ));
        assert_eq!(getpriority_process(id).unwrap(), original);
    }

    #[test]
    fn rollback_refuses_changed_values_and_reports_unverified_work() {
        let child = PrivateChild::spawn(false);
        let target = child.target();
        let uid = active_uid().unwrap();
        let mut request = PriorityRequest::new(target, 19).unwrap();
        let snapshot = Snapshot::read(request, uid, u64::MAX).unwrap();
        let entry = &snapshot.entries[0];
        let id = Some(entry.task.id);
        // Only mutate the disposable child. The most recent value is
        // different from the one a failed batch would try to roll back.
        setpriority_process(id, 19).unwrap();
        request.nice = 18;
        for end in [0, u64::MAX] {
            let failure = snapshot.restore(request, uid, end, &[entry], TargetError::Changed);
            assert!(matches!(
                failure,
                TargetError::Partial {
                    updated: 1,
                    total: 1
                }
            ));
            assert_eq!(getpriority_process(id).unwrap(), 19);
        }
        assert!(matches!(
            snapshot.restore(request, uid, 0, &[], TargetError::Denied),
            TargetError::Denied
        ));
    }
}
