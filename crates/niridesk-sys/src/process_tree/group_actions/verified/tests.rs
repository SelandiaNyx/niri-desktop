//! Deterministic races over synthetic process identities. Never read the
//! host process table or send a signal. The action callback records IDs.

use super::*;

const SCOPE: &str = "/user.slice/user-1010.slice/user@1010.service/app.slice/app-editor-32.scope";
const NEXT: &str = "/user.slice/user-1010.slice/user@1010.service/app.slice/app-editor-45.scope";
const SERVICE: &str = "/user.slice/user-1010.slice/user@1010.service/app.slice/editor.service";

fn observed(scope: &str, parent: i32) -> Observation {
    Observation {
        scope: scope.into(),
        parent,
    }
}

fn claim(path: &str) -> Claim {
    Claim::new(1010, [(32, 1, path), (33, 32, path)].into_iter()).unwrap()
}

#[test]
fn stale_selection_or_pid_reuse_stops_the_whole_preflight() {
    for replacement in [false, true] {
        let result = execute(
            &[32, 33],
            1010,
            Some(&claim(SCOPE)),
            |t| t,
            |pid| match pid {
                33 if replacement => Err(TargetError::Changed),
                33 => Ok(observed(NEXT, 32)),
                _ => Ok(observed(SCOPE, 1)),
            },
            |_| panic!("no action is safe"),
        );
        assert!(matches!(result, Err(TargetError::Changed)));
    }
    let conflict = execute(
        &[(32, 101), (32, 102)],
        1010,
        None,
        |(pid, _)| pid,
        |_| Ok(observed(SCOPE, 1)),
        |_| panic!("conflicting start identities"),
    );
    assert!(matches!(conflict, Err(TargetError::Changed)));
}

#[test]
fn moving_the_entire_app_to_another_valid_scope_also_requires_new_confirmation() {
    let result = execute(
        &[32, 33],
        1010,
        Some(&claim(SCOPE)),
        |t| t,
        |_| Ok(observed(NEXT, 1)),
        |_| panic!("expired selection"),
    );
    assert!(matches!(result, Err(TargetError::Changed)));
}

#[test]
fn immediate_callers_cannot_mix_scopes_or_control_system_services() {
    for path in [
        NEXT,
        "/system.slice/example.service",
        "/lxc.payload.example",
        "",
    ] {
        let result = execute(
            &[32, 33],
            1010,
            None,
            |t| t,
            |pid| Ok(observed(if pid == 32 { SCOPE } else { path }, 1)),
            |_| panic!("unverified mixed group"),
        );
        assert!(matches!(result, Err(TargetError::Protected)));
    }
}

#[test]
fn user_service_reparenting_requires_a_new_selection() {
    let result = execute(
        &[32, 33],
        1010,
        Some(&claim(SERVICE)),
        |t| t,
        |_| Ok(observed(SERVICE, 1)),
        |_| panic!("changed parent"),
    );
    assert!(matches!(result, Err(TargetError::Changed)));
}

#[test]
fn a_move_after_preflight_skips_that_member_and_reports_partial_completion() {
    let mut observations = 0;
    let mut acted = Vec::new();
    let summary = execute(
        &[32, 33],
        1010,
        Some(&claim(SCOPE)),
        |t| t,
        |pid| {
            observations += 1;
            let path = if pid == 32 && observations > 2 {
                NEXT
            } else {
                SCOPE
            };
            Ok(observed(path, 1))
        },
        |pid| {
            acted.push(pid);
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(acted, [33]);
    assert_eq!(
        (summary.requested, summary.succeeded, summary.failed),
        (2, 1, 1)
    );
}

#[test]
fn verified_descendants_run_first_and_natural_exits_are_not_failures() {
    let mut acted = Vec::new();
    let summary = execute(
        &[32, 33, 33, 34],
        1010,
        Some(&claim(SERVICE)),
        |t| t,
        |pid| match pid {
            34 => Err(TargetError::Gone),
            33 => Ok(observed(SERVICE, 32)),
            _ => Ok(observed(SERVICE, 1)),
        },
        |pid| {
            acted.push(pid);
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(acted, [33, 32]);
    assert_eq!(
        (summary.requested, summary.succeeded, summary.already_exited),
        (3, 2, 1)
    );
}
