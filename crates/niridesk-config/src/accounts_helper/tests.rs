//! Synthetic authorization decisions only. Never call authorized(), the
//! system reader, a group utility, PKEXEC, or any real authentication file.

use super::*;

pub(super) fn sample() -> LocalAccounts {
    LocalAccounts::parse(
        "alex:x:1001:1001::/home/alex:/bin/sh\ncasey:x:1002:1002::/home/casey:/bin/sh\n",
        "alex:x:1001:\ncasey:x:1002:\nwheel:x:998:casey,alex\ndocker:x:997:\n",
        "UID_MIN 1000\n",
        "/bin/sh\n",
        "passwd: files\ngroup: files\n",
    )
    .unwrap()
}

#[test]
fn requests_are_bound_to_the_local_actor_and_fixed_arguments() {
    let snapshot = sample();
    let request = snapshot.prepare("casey", "wheel", false).unwrap();
    assert!(reject_checks());
    assert_eq!(check(&snapshot, &request, 0), Err(Refusal::Caller));
    assert_eq!(check(&snapshot, &request, 61186), Err(Refusal::Caller));
    assert_eq!(check(&snapshot, &request, 1001), Ok(()));
    assert_eq!(
        check(&snapshot, &request, 1002),
        Err(Refusal::OtherAdministratorRequired)
    );
    assert_eq!(fixed_arguments(&request), ["-d", "casey", "--", "wheel"]);
    let add = snapshot.prepare("alex", "docker", true).unwrap();
    assert_eq!(fixed_arguments(&add), ["-a", "alex", "--", "docker"]);
}

#[test]
fn group_admin_and_alternate_access_never_masquerade_as_revocation() {
    let snapshot = sample();
    let request = snapshot.prepare("casey", "wheel", false).unwrap();
    assert_eq!(
        state::check_group(&snapshot, &request, "wheel:!::alex,casey"),
        Ok(())
    );
    for bad in [
        "",
        "wheel:!:casey:casey,alex",
        "wheel:enabled::casey,alex",
        "wheel:!::casey",
        "wheel:!::casey,alex,casey",
        "wheel:!::casey,alex\nwheel:!::casey,alex",
    ] {
        assert_eq!(
            state::check_group(&snapshot, &request, bad),
            Err(Refusal::PrivateState)
        );
    }
}

#[test]
fn a_disabled_or_expired_administrator_is_not_a_fallback() {
    let snapshot = sample();
    let request = snapshot.prepare("casey", "wheel", false).unwrap();
    let active = "$y$fixture$sample$...........................................:90:0:100:7:::";
    let target = format!("casey:{active}\n");
    let both = format!("{target}alex:{active}\n");
    assert_eq!(
        state::check_users(&snapshot, &request, &both, 100, 1002),
        Ok(())
    );
    assert_eq!(
        state::check_users(&snapshot, &request, &target, 100, 1002),
        Err(Refusal::LastAdmin)
    );
    for disabled in [
        "!:90:0:100:7:::",
        "$unknown$format$field:90:0:100:7:::",
        "$y$fixture$sample$short:90:0:100:7:::",
        "*:90:0:100:7:::",
        ":90:0:100:7:::",
        "$y$fixture$sample$...........................................:90:0:10:7:::",
        "$y$fixture$sample$...........................................:90:0:100:7::100:",
        "$y$fixture$sample$...........................................:0:0:100:7:::",
    ] {
        let no_fallback = format!("{target}alex:{disabled}\n");
        assert_eq!(
            state::check_users(&snapshot, &request, &no_fallback, 100, 1002),
            Err(Refusal::LastAdmin)
        );
        let locked = format!("casey:{disabled}\nalex:{active}\n");
        assert_eq!(
            state::check_users(&snapshot, &request, &locked, 100, 1002),
            Err(Refusal::Locked)
        );
    }
    assert!(
        state::check_users(&snapshot, &request, &format!("{both}{target}"), 100, 1002).is_err()
    );
}

#[test]
fn remaining_wheel_may_be_primary_but_never_an_unrelated_actor() {
    let before=LocalAccounts::parse(
        "alex:x:1001:998::/home/alex:/bin/sh\ncasey:x:1002:1002::/home/casey:/bin/sh\nothers:x:1003:1002::/home/others:/bin/sh\n",
        "casey:x:1002:\nwheel:x:998:casey\n","","/bin/sh\n","passwd: files\ngroup: files\n",
    ).unwrap();
    let request = before.prepare("casey", "wheel", false).unwrap();
    let status = format!("$6$fixture${}:90:0:100:7:::", ".".repeat(86));
    let enabled = format!("alex:{status}\ncasey:{status}\nothers:{status}\n");
    assert_eq!(
        state::check_users(&before, &request, &enabled, 100, 1003),
        Ok(())
    );
    let disabled = enabled.replace("alex:", "alex:!");
    assert_eq!(
        state::check_users(&before, &request, &disabled, 100, 1003),
        Err(Refusal::LastAdmin)
    );
    let disabled = enabled.replace("others:", "others:!");
    assert_eq!(
        state::check_users(&before, &request, &disabled, 100, 1003),
        Err(Refusal::Locked)
    );
    assert_eq!(
        state::check_users(&before, &request, &enabled, 100, 998),
        Err(Refusal::Locked)
    );
}

#[test]
fn only_success_and_both_matching_group_files_issue_a_receipt() {
    let before = sample();
    let request = before.prepare("casey", "wheel", false).unwrap();
    let after = LocalAccounts::parse(
        "alex:x:1001:1001::/home/alex:/bin/sh\ncasey:x:1002:1002::/home/casey:/bin/sh\n",
        "alex:x:1001:\ncasey:x:1002:\nwheel:x:998:alex\ndocker:x:997:\n",
        "",
        "/bin/sh\n",
        "passwd: files\ngroup: files\n",
    )
    .unwrap();
    let wrong = state::check_group(&after, &request, "wheel:!::alex,casey");
    let correct = state::check_group(&after, &request, "wheel:!::alex");
    assert_eq!(
        postcondition(&before, &request, Ok(()), &after, correct),
        Ok(())
    );
    assert_eq!(
        postcondition(&before, &request, Ok(()), &after, wrong),
        Err(Refusal::Unverified)
    );
    assert_eq!(
        postcondition(&before, &request, Ok(()), &before, correct),
        Err(Refusal::Unverified)
    );
    for error in [Refusal::TimedOut, Refusal::Write, Refusal::Unavailable] {
        assert_eq!(
            postcondition(&before, &request, Err(error), &after, correct),
            Err(Refusal::Unverified)
        );
        assert_eq!(
            postcondition(&before, &request, Err(error), &before, correct),
            Err(error)
        );
    }
}
