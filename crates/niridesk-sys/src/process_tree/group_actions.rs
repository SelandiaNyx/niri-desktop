//! Batch process controls. The GUI passes the identities shown at confirmation time,
//! not a fresh application-name search or a list of numeric PIDs. Reject conflicting
//! identities up front and report normal exits separately from real failures.

use super::models_and_classify::{GroupOpSummary, ProcessGroup};
use crate::system_ops::SystemOpsError;
use niridesk_process::{ProcessTarget, TargetError, UserSignal};
use std::collections::HashSet;

use super::models_and_classify::{
    CgroupGroupUnit, extract_cgroup_grouping_unit, is_session_barrier_process,
};

impl ProcessGroup {
    /// Titles may group by fuzzy aliases or comm. They are not proof that a bulk
    /// signal would be safe. Keep the whole group read-only when evidence is mixed.
    pub fn control_targets(&self) -> Vec<ProcessTarget> {
        let mut targets = Vec::with_capacity(self.members.len());
        let mut family = Vec::with_capacity(self.members.len());
        for node in &self.members {
            let p = &node.process;
            let Some(target) = p.target else {
                return Vec::new();
            };
            if target.pid() != p.pid
                || !p.owned_by_current_user
                || is_session_barrier_process(p)
                || self.controllable_pids.binary_search(&p.pid).is_err()
            {
                return Vec::new();
            }
            targets.push(target);
            family.push((p.pid, p.ppid, p.cgroup_path.as_str()));
        }
        if one_application(&family) {
            targets
        } else {
            Vec::new()
        }
    }
}

fn one_application(family: &[(i32, i32, &str)]) -> bool {
    let Some(&(_, _, scope)) = family.first() else {
        return false;
    };
    let ids: HashSet<_> = family.iter().map(|&(pid, _, _)| pid).collect();
    if ids.len() != family.len() {
        return false;
    }
    // session scopes and services can host unrelated applications. Only a full
    // (not possibly truncated) app scope is enough to link independent branches.
    if scope.len() < 512
        && matches!(
            extract_cgroup_grouping_unit(scope),
            Some(CgroupGroupUnit::AppScope { unit, root_pid, .. }) if unit.starts_with("app-") || (unit.starts_with("run-p") && root_pid.is_some())
        )
        && family.iter().all(|&(_, _, path)| path == scope)
    {
        return true;
    }

    // Otherwise require exactly one connected parent tree. Counting the roots
    // alone misses disconnected cycles introduced by races in procfs snapshots.
    let mut children = std::collections::HashMap::<i32, Vec<i32>>::new();
    let mut roots = Vec::new();
    for &(pid, parent, _) in family {
        if ids.contains(&parent) {
            children.entry(parent).or_default().push(pid);
        } else {
            roots.push(pid);
        }
    }
    if roots.len() != 1 {
        return false;
    }
    let mut reached = 0;
    while let Some(pid) = roots.pop() {
        reached += 1;
        if let Some(kids) = children.remove(&pid) {
            roots.extend(kids);
        }
    }
    reached == ids.len()
}

fn batch(
    targets: &[ProcessTarget],
    apply: impl Fn(ProcessTarget) -> Result<(), TargetError>,
) -> Result<GroupOpSummary, TargetError> {
    if targets.is_empty() {
        return Err(TargetError::Protected);
    }
    let mut seen = std::collections::HashMap::with_capacity(targets.len());
    let mut live = Vec::with_capacity(targets.len());
    let mut summary = GroupOpSummary::default();
    for &target in targets {
        if let Some(previous) = seen.insert(target.pid(), target) {
            if previous != target {
                return Err(TargetError::Changed);
            }
            continue;
        }
        summary.requested += 1;
        // If any identity now points elsewhere, stop before touching *any* member.
        // Normal exits between displaying and confirming a group are harmless.
        match target.verify() {
            Ok(()) => live.push(target),
            Err(TargetError::Gone) => summary.already_exited += 1,
            Err(error) => return Err(error),
        }
    }
    for target in live {
        match apply(target) {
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

pub fn signal_process_group(
    targets: &[ProcessTarget],
    action: UserSignal,
) -> Result<GroupOpSummary, TargetError> {
    batch(targets, |target| target.signal(action))
}

pub fn set_group_affinity(
    targets: &[ProcessTarget],
    cpu_ids: &[u32],
) -> Result<GroupOpSummary, TargetError> {
    if cpu_ids.is_empty() {
        return Err(TargetError::Invalid);
    }
    batch(targets, |target| target.set_affinity(cpu_ids).map(drop))
}

// Legacy callers may still supply a fresh set of PIDs. Resolve all identities before
// doing anything. The application never takes this path for a delayed operation.
fn immediate(
    pids: &[i32],
    act: impl FnOnce(&[ProcessTarget]) -> Result<GroupOpSummary, TargetError>,
) -> Result<GroupOpSummary, SystemOpsError> {
    let mut targets = Vec::with_capacity(pids.len());
    let mut seen = HashSet::new();
    let mut skipped = 0;
    let mut exited = 0;
    for &pid in pids {
        if !seen.insert(pid) {
            continue;
        }
        match ProcessTarget::observe(pid) {
            Ok(t) => targets.push(t),
            Err(TargetError::Protected | TargetError::Denied) => skipped += 1,
            Err(TargetError::Gone) => exited += 1,
            Err(err) => return Err(err.into()),
        }
    }
    let mut summary = if targets.is_empty() && exited > 0 {
        GroupOpSummary::default()
    } else {
        act(&targets)?
    };
    summary.skipped_protected += skipped;
    summary.requested += exited;
    summary.already_exited += exited;
    Ok(summary)
}

pub fn terminate_user_process_group(
    pids: &[i32],
    force_sigkill: bool,
) -> Result<GroupOpSummary, SystemOpsError> {
    let action = if force_sigkill {
        UserSignal::Kill
    } else {
        UserSignal::Terminate
    };
    immediate(pids, |targets| signal_process_group(targets, action))
}

pub fn suspend_or_resume_process_group(
    pids: &[i32],
    suspend: bool,
) -> Result<GroupOpSummary, SystemOpsError> {
    let action = if suspend {
        UserSignal::Suspend
    } else {
        UserSignal::Resume
    };
    immediate(pids, |targets| signal_process_group(targets, action))
}

pub fn apply_cpu_affinity_to_group(
    pids: &[i32],
    cpu_ids: &[u32],
) -> Result<GroupOpSummary, SystemOpsError> {
    if cpu_ids.is_empty() {
        return Err(TargetError::Invalid.into());
    }
    immediate(pids, |targets| set_group_affinity(targets, cpu_ids))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_names_services_and_cycles_are_not_bulk_authority() {
        let session = "/user.slice/session-42.scope";
        let service = "/user.slice/niri.service";
        for cg in [
            "",
            "/",
            "/generic.scope",
            session,
            service,
            "/lxc.payload.waydroid",
        ] {
            assert!(!one_application(&[(4, 2, cg), (5, 2, cg)]));
            assert!(one_application(&[(5, 4, cg), (4, 2, cg)]));
        }
        assert!(!one_application(&[(4, 5, ""), (5, 4, ""), (6, 1, "")]));
        assert!(!one_application(&[(4, 2, ""), (4, 2, "")]));
        assert!(!one_application(&[]));
    }

    #[test]
    fn dedicated_app_scope_can_link_separate_branches() {
        let scope = "/user.slice/app.slice/app-editor-203.scope";
        assert!(one_application(&[(203, 2, scope), (421, 2, scope)]));
        assert!(!one_application(&[
            (203, 2, scope),
            (421, 2, "/other/app-editor-203.scope")
        ]));
    }
}
