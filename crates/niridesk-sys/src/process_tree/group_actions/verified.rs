//! Two checks for every group change. A stale selection aborts preflight
//! before any operation. Recheck the same membership before each action,
//! since earlier calls and concurrent service managers can move or exit tasks.

use std::collections::HashMap;
use std::path::PathBuf;

use niridesk_process::{ProcessTarget, TargetError, stat_counters};

use super::super::membership::{UserUnit, read_path, user_unit};
use super::super::models_and_classify::GroupOpSummary;
use super::selection::Claim;
use crate::fs_safe;

struct Observation {
    scope: String,
    parent: i32,
}

fn inspect(target: ProcessTarget, uid: u32) -> Result<Observation, TargetError> {
    target.verify()?;
    let root = PathBuf::from(format!("/proc/{}", target.pid()));
    let mut buf = String::new();
    let scope = read_path(&root.join("cgroup"), &mut buf)?.ok_or(TargetError::Protected)?;
    let parent = match user_unit(scope, uid) {
        Some(UserUnit::Service) => {
            let stat = fs_safe::read_string_bounded_strict(&root.join("stat"), 4096, true)?;
            stat_counters(&stat).ok_or(TargetError::Changed)?.0
        }
        Some(UserUnit::Application) => 0,
        None => return Err(TargetError::Protected),
    };
    Ok(Observation {
        scope: scope.to_owned(),
        parent,
    })
}

pub(super) fn batch(
    targets: &[ProcessTarget],
    expected: Option<&Claim>,
    apply: impl Fn(ProcessTarget) -> Result<(), TargetError>,
) -> Result<GroupOpSummary, TargetError> {
    let uid = fs_safe::real_uid();
    if uid == 0 || uid != fs_safe::effective_uid() {
        return Err(TargetError::Protected);
    }
    execute(
        targets,
        uid,
        expected,
        ProcessTarget::pid,
        |t| inspect(t, uid),
        apply,
    )
}

fn execute<T: Copy + Eq>(
    targets: &[T],
    uid: u32,
    expected: Option<&Claim>,
    pid: impl Fn(T) -> i32,
    mut inspect: impl FnMut(T) -> Result<Observation, TargetError>,
    mut apply: impl FnMut(T) -> Result<(), TargetError>,
) -> Result<GroupOpSummary, TargetError> {
    if targets.is_empty() {
        return Err(TargetError::Protected);
    }
    let mut seen = HashMap::with_capacity(targets.len());
    let mut live = Vec::with_capacity(targets.len());
    let mut summary = GroupOpSummary::default();
    for &target in targets {
        if let Some(previous) = seen.insert(pid(target), target) {
            if previous != target {
                return Err(TargetError::Changed);
            }
            continue;
        }
        summary.requested += 1;
        match inspect(target) {
            Ok(row) => {
                if expected
                    .is_some_and(|claim| !claim.contains(uid, pid(target), row.parent, &row.scope))
                {
                    return Err(TargetError::Changed);
                }
                live.push((target, row));
            }
            Err(TargetError::Gone) => summary.already_exited += 1,
            Err(error) => return Err(error),
        }
    }
    if live.is_empty() {
        return Ok(summary);
    }
    // Immediate compatibility APIs must prove current ownership too.
    // A service may have lost its root since the user opened the card.
    let family = live
        .iter()
        .map(|(t, row)| (pid(*t), row.parent, row.scope.as_str()));
    let current = Claim::new(uid, family).ok_or(TargetError::Protected)?;

    // Studio supplies pre-order trees. Act on descendants first so a
    // requested parent exit cannot itself invalidate its children.
    for (target, _) in live.into_iter().rev() {
        let result = inspect(target).and_then(|row| {
            if !current.contains(uid, pid(target), row.parent, &row.scope) {
                return Err(TargetError::Changed);
            }
            // The final signal uses a newly checked pidfd. A membership
            // read and a kernel action cannot be one atomic syscall.
            apply(target)
        });
        match result {
            Ok(()) => summary.succeeded += 1,
            Err(TargetError::Gone) => summary.already_exited += 1,
            Err(TargetError::Protected | TargetError::Denied) => summary.skipped_protected += 1,
            Err(error) => {
                summary.failed += 1;
                summary.first_error.get_or_insert_with(|| error.to_string());
            }
        }
    }
    Ok(summary)
}

#[cfg(test)]
mod tests;
