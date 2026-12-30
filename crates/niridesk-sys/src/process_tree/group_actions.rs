//! Batch process controls. The GUI passes the identities shown at confirmation time,
//! not a fresh application-name search or a list of numeric PIDs. Reject conflicting
//! identities up front and report normal exits separately from real failures.

use super::models_and_classify::GroupOpSummary;
use crate::system_ops::SystemOpsError;
use niridesk_process::{ProcessTarget, TargetError, UserSignal};
use std::collections::HashSet;

mod selection;
mod verified;

pub use selection::GroupSelection;
use verified::batch;

#[cfg(test)]
mod ownership_tests;

/// Immediate only. Studio keeps a GroupSelection across confirmation.
pub fn signal_process_group(
    targets: &[ProcessTarget],
    action: UserSignal,
) -> Result<GroupOpSummary, TargetError> {
    batch(targets, None, |target| target.signal(action))
}

pub fn set_group_affinity(
    targets: &[ProcessTarget],
    cpu_ids: &[u32],
) -> Result<GroupOpSummary, TargetError> {
    if cpu_ids.is_empty() {
        return Err(TargetError::Invalid);
    }
    batch(targets, None, |target| {
        target.set_affinity(cpu_ids).map(drop)
    })
}

// Legacy callers may still supply a fresh set of PIDs. Resolve all identities before
// doing anything. The application never takes this path for a delayed operation.
fn immediate(
    pids: &[i32],
    act: impl FnOnce(&[ProcessTarget]) -> Result<GroupOpSummary, TargetError>,
) -> Result<GroupOpSummary, SystemOpsError> {
    let mut targets = Vec::with_capacity(pids.len());
    let mut seen = HashSet::new();
    let mut exited = 0;
    for &pid in pids {
        if !seen.insert(pid) {
            continue;
        }
        match ProcessTarget::observe(pid) {
            Ok(t) => targets.push(t),
            Err(TargetError::Gone) => exited += 1,
            Err(err) => return Err(err.into()),
        }
    }
    let mut summary = if targets.is_empty() && exited > 0 {
        GroupOpSummary::default()
    } else {
        act(&targets)?
    };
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
    use super::selection::Claim;

    #[test]
    fn unknown_roots_session_scopes_and_containers_are_individual_only() {
        let session = "/user.slice/user-1010.slice/session-42.scope";
        for cg in [
            "",
            "/",
            "/generic.scope",
            session,
            "/system.slice/sync.service",
            "/lxc.payload.waydroid",
        ] {
            for parent in [2, 4] {
                let family = [(4, 2, cg), (5, parent, cg)];
                assert!(Claim::new(1010, family.into_iter()).is_none());
            }
        }
        assert!(Claim::new(1010, std::iter::empty()).is_none());
    }

    #[test]
    fn a_user_service_also_requires_one_connected_tree() {
        let service = "/user.slice/user-1010.slice/user@1010.service/app.slice/sync.service";
        let valid = |pairs: &[(i32, i32)]| {
            Claim::new(
                1010,
                pairs.iter().map(|&(pid, parent)| (pid, parent, service)),
            )
            .is_some()
        };
        assert!(valid(&[(5, 4), (4, 2)]));
        assert!(!valid(&[(4, 2), (5, 2)]));
        assert!(!valid(&[(4, 5), (5, 4), (6, 1)]));
        assert!(!valid(&[(4, 2), (4, 2)]));
    }

    #[test]
    fn dedicated_app_scope_can_link_separate_branches() {
        let scope = "/user.slice/user-1010.slice/user@1010.service/app.slice/app-editor-203.scope";
        let family = [(203, 2, scope), (421, 2, scope)];
        assert!(Claim::new(1010, family.into_iter()).is_some());
        assert!(Claim::new(1011, family.into_iter()).is_none());
        let mixed = [(203, 2, scope), (421, 2, "/other/app-editor-203.scope")];
        assert!(Claim::new(1010, mixed.into_iter()).is_none());
    }
}
