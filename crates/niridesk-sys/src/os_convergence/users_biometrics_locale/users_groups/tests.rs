//! Pure group action tests. No real NSS, user, helper or group utility.

use super::*;

const USERS: &str =
    "alex:x:1001:1001::/home/alex:/bin/zsh\nchris:x:1002:1002::/home/chris:/bin/sh\n";
const GROUPS: &str = "alex:x:1001:\nchris:x:1002:\nwheel:x:998:chris\nvideo:x:985:\n";

fn state(users: &str, groups: &str) -> AccountsOverview {
    AccountsOverview {
        actor: 1001,
        source: Arc::new(
            LocalAccounts::parse(
                users,
                groups,
                "",
                "/bin/sh\n/bin/zsh\n",
                "passwd: files\ngroup: files\n",
            )
            .unwrap(),
        ),
        helper: Some("/unreachable/fixture-account-helper"),
    }
}

#[test]
fn review_requires_a_known_local_user_existing_group_and_safe_target() {
    let mut view = state(USERS, GROUPS);
    assert_eq!(view.membership("alex", "video"), Ok(Membership::Absent));
    assert_eq!(
        view.membership("chris", "wheel"),
        Ok(Membership::Supplementary)
    );
    for bad_user in [
        "alex ",
        " alex",
        "-alex",
        "a\nlex",
        "a\u{200b}lex",
        "ALEX",
        "1001",
        "root",
    ] {
        assert!(view.review(bad_user, "video", true).is_err());
    }
    for bad_group in [
        "root",
        "docker",
        "disk",
        " VIDEO",
        "video\n",
        "video ",
        "/etc/group",
    ] {
        assert!(view.review("alex", bad_group, true).is_err());
    }
    assert_eq!(
        view.check("chris", "wheel", false),
        Err(GroupError::Policy(AccountError::LastAdministrator))
    );
    let primary = state(&USERS.replace("1001:1001", "1001:985"), GROUPS);
    assert_eq!(primary.membership("alex", "video"), Ok(Membership::Primary));
    assert_eq!(
        primary.check("alex", "video", false),
        Err(GroupError::Policy(AccountError::PrimaryGroup))
    );
    view.helper = None;
    assert_eq!(
        view.check("alex", "video", true),
        Err(GroupError::MissingHelper)
    );
    assert!(view.review("alex", "video", true).is_err());
}

#[test]
fn checked_transition_rejects_rebinding_and_unconfirmed_command_results() {
    let before = state(USERS, GROUPS);
    let review = before.review("alex", "video", true).unwrap();
    let args = review.arguments(&before).unwrap();
    assert_eq!(args.len(), 10);
    assert!(args[9].parse::<u64>().is_ok());
    assert_eq!(args[0], "/unreachable/fixture-account-helper");
    assert_eq!(
        &args[1..8],
        [
            "membership-v1",
            "add",
            "alex",
            "1001",
            "1001",
            "video",
            "985"
        ]
    );
    assert!(!review.valid_for(&state(&USERS.replace("1001:1001", "1030:1001"), GROUPS)));
    assert!(!review.valid_for(&state(USERS, &GROUPS.replace("985", "986"))));
    assert!(review.clone().checked_result(before.clone()).is_err());
    let after = state(USERS, &GROUPS.replace("985:", "985:alex"));
    let receipt = review.checked_result(after.clone()).unwrap();
    let undo = receipt.undo.unwrap();
    assert!(undo.valid_for(&after));
    assert!(!undo.valid_for(&before));
    assert_eq!(undo.arguments(&after).unwrap()[2], "remove");
    assert!(undo.checked_result(before).is_ok());
}

#[test]
fn unknown_admin_or_auth_failure_never_reports_a_success() {
    for (code, expected) in [
        (126, GroupError::Cancelled),
        (127, GroupError::Denied),
        (65, AccountError::Changed.into()),
        (66, GroupError::PrivateState),
        (67, GroupError::Locked),
        (68, AccountError::LastAdministrator.into()),
        (69, GroupError::MissingHelper),
        (70, GroupError::Denied),
        (71, GroupError::TimedOut),
        (72, AccountError::Unverified.into()),
        (74, AccountError::OtherAdministratorRequired.into()),
        (12, GroupError::Failed),
    ] {
        assert_eq!(
            classify(PkexecError::from_exit(code, "private diagnostics")),
            expected
        );
    }
}

#[test]
fn an_interrupted_group_update_is_never_claimed_as_success_or_retried() {
    let before = state(USERS, GROUPS);
    let after = state(USERS, &GROUPS.replace("985:", "985:alex"));
    let review = before.review("alex", "video", true).unwrap();
    for failure in [GroupError::TimedOut, GroupError::Failed, GroupError::Denied] {
        assert!(matches!(
            review.clone().reconcile(Err(failure), Ok(after.clone())),
            Err(GroupError::PartialChange)
        ));
        assert!(
            matches!(review.clone().reconcile(Err(failure),Ok(before.clone())),Err(error) if error==failure)
        );
    }
    assert!(matches!(
        review.clone().reconcile(Ok(()), Err(GroupError::Failed)),
        Err(GroupError::Policy(AccountError::Unverified))
    ));
    let foreign = state(USERS, &GROUPS.replace("985:", "985:chris"));
    assert!(matches!(
        review.reconcile(Err(GroupError::TimedOut), Ok(foreign)),
        Err(GroupError::Policy(AccountError::Unverified))
    ));
}

#[test]
fn wheel_revocation_requires_a_separate_local_administrator() {
    let before = state(USERS, &GROUPS.replace("998:chris", "998:chris,alex"));
    let blocked = GroupError::Policy(AccountError::OtherAdministratorRequired);
    assert_eq!(before.check("alex", "wheel", false), Err(blocked));
    let review = before.review("chris", "wheel", false).unwrap();
    let mut other = before.clone();
    other.actor = 1002;
    assert!(!review.valid_for(&other));
    let outsider = state(
        &format!("{USERS}t:x:1003:1001::/home/t:/bin/sh\n"),
        &GROUPS.replace("998:chris", "998:chris,alex"),
    );
    let outsider = AccountsOverview {
        actor: 1003,
        ..outsider
    };
    assert_eq!(outsider.check("chris", "wheel", false), Err(blocked));
    let granted = state(USERS, GROUPS).review("alex", "wheel", true).unwrap();
    assert!(granted.checked_result(before).unwrap().undo.is_none());
}
