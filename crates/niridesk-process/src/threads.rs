//! Live scheduling for one verified thread group. Linux exposes numeric TIDs for
//! setpriority and sched_setaffinity, so re-check membership at each write and verify
//! the result. A disappearing worker is normal. Never report success on zero writes,
//! a clipped CPU mask, or a partly applied update. No Polkit or persistent rules here.

use rustix::{
    process::{Pid, getpriority_process, setpriority_process},
    thread::{CpuSet, sched_getaffinity, sched_setaffinity},
};
use std::{fs, path::PathBuf};

use crate::{
    ProcessTarget, TargetError,
    identity::{active_uid, credentials, positive_pid, read_proc, stat_counters},
};

const MAX_THREADS: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThreadChange {
    pub updated: usize,
    pub exited: usize,
}

struct Task {
    id: Pid,
    ticks: u64,
    dir: PathBuf,
}

impl Task {
    fn start(dir: &std::path::Path) -> Result<u64, TargetError> {
        let stat = read_proc(&dir.join("stat"))?;
        stat_counters(&stat)
            .map(|(_, _, start)| start)
            .ok_or(TargetError::Changed)
    }

    /// Check through the leader's task directory, not /proc/<tid>. Another process
    /// reusing this number cannot appear under the original leader.
    fn check(&self, target: ProcessTarget) -> Result<(), TargetError> {
        let status = read_proc(&self.dir.join("status"))?;
        credentials(&status, target.pid, target.uid)?;
        if Self::start(&self.dir)? != self.ticks {
            return Err(TargetError::Changed);
        }
        Ok(())
    }
}

fn tasks(target: ProcessTarget) -> Result<Vec<Task>, TargetError> {
    let mut tasks = Vec::new();
    for entry in fs::read_dir(format!("/proc/{}/task", target.pid))? {
        let entry = entry?;
        if tasks.len() == MAX_THREADS {
            return Err(TargetError::TooManyThreads);
        }
        let raw = entry
            .file_name()
            .to_string_lossy()
            .parse()
            .map_err(|_| TargetError::Invalid)?;
        let id = positive_pid(raw)?;
        let dir = entry.path();
        let ticks = match Task::start(&dir) {
            Err(TargetError::Gone) if raw != target.pid => continue,
            result => result?,
        };
        tasks.push(Task { id, ticks, dir });
    }
    if !tasks.iter().any(|task| task.id.as_raw_pid() == target.pid) {
        return Err(TargetError::Gone);
    }
    tasks.sort_by_key(|task| task.id.as_raw_pid() != target.pid);
    Ok(tasks)
}

fn permission_mask(cpus: &[u32]) -> Result<CpuSet, TargetError> {
    if cpus.is_empty() {
        return Err(TargetError::Invalid);
    }
    let mut mask = CpuSet::new();
    for &id in cpus {
        if id as usize >= CpuSet::MAX_CPU {
            return Err(TargetError::RestrictedMask);
        }
        mask.set(id as usize);
    }
    Ok(mask)
}

impl ProcessTarget {
    /// Snapshot before the first write. Revalidate each TID (including the leader)
    /// immediately before changing it. These syscalls have no pidfd form and cannot
    /// provide a fully atomic group-wide transaction.
    fn change_tasks<T>(
        self,
        uid: u32,
        prepare: impl Fn(Pid) -> Result<T, TargetError>,
        apply: impl Fn(&Task, &T) -> Result<(), TargetError>,
        undo: impl Fn(&Task, &T) -> Result<(), TargetError>,
    ) -> Result<ThreadChange, TargetError> {
        let _handle = self.checked_handle(uid)?;
        let tasks = tasks(self)?;
        let mut snapshot = Vec::with_capacity(tasks.len());
        let mut exited = 0;
        for task in &tasks {
            match task.check(self).and_then(|_| prepare(task.id)) {
                Ok(before) => snapshot.push((task, before)),
                Err(TargetError::Gone) if task.id.as_raw_pid() != self.pid => exited += 1,
                Err(err) => return Err(err),
            }
        }
        let mut applied = Vec::with_capacity(snapshot.len());
        for (task, before) in &snapshot {
            let outcome = self
                .checked_handle(uid)
                .and_then(|_| task.check(self))
                .and_then(|_| apply(task, before));
            match outcome {
                Ok(()) => applied.push((*task, before)),
                Err(TargetError::Gone) if task.id.as_raw_pid() != self.pid => exited += 1,
                Err(err) => {
                    // A less privileged caller may lack permission to restore a prior
                    // nice level. Report partial changes instead of hiding the failure.
                    let mut remaining = 0;
                    for (task, old) in applied.into_iter().rev() {
                        match self
                            .checked_handle(uid)
                            .and_then(|_| task.check(self))
                            .and_then(|_| undo(task, old))
                        {
                            Ok(()) | Err(TargetError::Gone) => {}
                            Err(_) => remaining += 1,
                        }
                    }
                    if remaining > 0 {
                        return Err(TargetError::Partial {
                            updated: remaining,
                            total: tasks.len(),
                        });
                    }
                    return Err(err);
                }
            }
        }
        if applied.is_empty() {
            return Err(TargetError::Gone);
        }
        self.checked_handle(uid)?;
        Ok(ThreadChange {
            updated: applied.len(),
            exited,
        })
    }

    pub fn set_affinity(self, cpus: &[u32]) -> Result<ThreadChange, TargetError> {
        let mask = permission_mask(cpus)?;
        self.change_tasks(
            active_uid()?,
            |id| Ok(sched_getaffinity(Some(id))?),
            |task, old| {
                let id = Some(task.id);
                sched_setaffinity(id, &mask)?;
                // cpusets and offline cores can silently intersect a requested mask.
                // Roll it back immediately, including the failing thread.
                match sched_getaffinity(id) {
                    Ok(actual) if actual == mask => Ok(()),
                    Err(rustix::io::Errno::SRCH) => Err(TargetError::Gone),
                    _ => {
                        self.checked_handle(active_uid()?)?;
                        task.check(self)?;
                        restore_mask(task, old).map_err(|_| TargetError::Partial {
                            updated: 1,
                            total: 1,
                        })?;
                        Err(TargetError::RestrictedMask)
                    }
                }
            },
            restore_mask,
        )
    }

    pub(crate) fn change_priority(
        self,
        uid: u32,
        nice: i32,
        elevated: bool,
    ) -> Result<ThreadChange, TargetError> {
        if !(-20..=19).contains(&nice) {
            return Err(TargetError::Invalid);
        }
        self.change_tasks(
            uid,
            |id| {
                let old = getpriority_process(Some(id))?;
                if !elevated && (nice < 0 || nice < old) {
                    return Err(TargetError::ElevationRequired);
                }
                Ok(old)
            },
            |task, _| set_nice(task.id, nice),
            |task, old| set_nice(task.id, *old),
        )
    }
}

fn set_nice(id: Pid, nice: i32) -> Result<(), TargetError> {
    setpriority_process(Some(id), nice)?;
    if getpriority_process(Some(id))? != nice {
        return Err(TargetError::Changed);
    }
    Ok(())
}

fn restore_mask(task: &Task, old: &CpuSet) -> Result<(), TargetError> {
    sched_setaffinity(Some(task.id), old)?;
    if sched_getaffinity(Some(task.id))? != *old {
        return Err(TargetError::RestrictedMask);
    }
    Ok(())
}
