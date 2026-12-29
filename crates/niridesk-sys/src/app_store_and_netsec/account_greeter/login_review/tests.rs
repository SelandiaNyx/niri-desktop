//! Pure review and result tests. No actual account reads, Polkit,
//! utility invocation, environment mutation or desktop connection.

use super::*;
use LoginShellError::*;

const HELPER: &str = "/usr/bin/niridesk-accounts";

fn fixture(uid: u32, who: &str, shell: &str) -> LoginShellOverview {
    let source = LoginShellCatalog::parse(
        uid,
        &format!("{who}:x:{uid}:2456::/home/{who}:{shell}\n"),
        "users:x:2456:\nwheel:x:998:reader\n",
        "UID_MIN 1200\n",
        "/bin/sh\n/usr/bin/fish\n/usr/bin/zsh\n",
        "passwd: files\ngroup: files\n",
    )
    .unwrap();
    LoginShellOverview {
        source: Arc::new(source),
        helper: Some(HELPER),
    }
}

fn before() -> LoginShellOverview {
    fixture(3210, "reader", "/bin/sh")
}
fn changed() -> LoginShellOverview {
    fixture(3210, "reader", "/usr/bin/fish")
}
fn plan() -> LoginShellReview {
    before().review("/usr/bin/fish").unwrap()
}

#[test]
fn helper_and_local_identity_are_bound_before_authentication() {
    let mut snapshot = before();
    let review = plan();
    assert!(snapshot.helper_available() && review.valid_for(&snapshot));
    assert_eq!(review.uid(), 3210);
    assert_eq!(review.username(), "reader");
    assert_eq!(review.previous(), "/bin/sh");
    assert_eq!(review.target(), "/usr/bin/fish");
    let args = review.arguments(&snapshot).unwrap();
    assert_eq!(args.len(), 9);
    assert_eq!(
        &args[..7],
        [
            HELPER,
            "login-shell-v1",
            "reader",
            "3210",
            "2456",
            "/bin/sh",
            "/usr/bin/fish"
        ]
    );
    assert!(
        args.iter()
            .all(|s| !s.contains("chsh") && !s.contains("/home"))
    );
    assert!(LoginShellRequest::parse(&args[1..8]).is_some());
    assert!(args[8].parse::<i64>().is_ok());
    for target in ["/bin/sh", "/usr/bin/nologin", "-s", "/tmp/fish"] {
        assert_eq!(snapshot.review(target).err(), Some(InvalidSelection));
    }
    for other in [
        changed(),
        fixture(3211, "reader", "/bin/sh"),
        fixture(3210, "writer", "/bin/sh"),
    ] {
        assert_eq!(review.arguments(&other), Err(Changed));
    }
    snapshot.helper = Some("/usr/local/bin/niridesk-accounts");
    assert_eq!(review.arguments(&snapshot), Err(Changed));
    snapshot.helper = None;
    assert_eq!(review.arguments(&snapshot), Err(MissingHelper));
    assert_eq!(snapshot.review("/usr/bin/fish").err(), Some(MissingHelper));
}

#[test]
fn verified_result_yields_a_session_inverse_and_no_op_or_race_does_not() {
    let update = plan().reconcile(Ok(()), Ok(changed())).unwrap();
    assert_eq!(update.snapshot.account().shell, "/usr/bin/fish");
    let undo = update.undo.unwrap();
    assert!(undo.valid_for(&changed()));
    assert!(!undo.valid_for(&before()));
    assert_eq!(undo.target(), "/bin/sh");
    assert_eq!(
        undo.reconcile(Ok(()), Ok(before()))
            .unwrap()
            .snapshot
            .account()
            .shell,
        "/bin/sh"
    );
    for other in [
        before(),
        fixture(3211, "reader", "/usr/bin/fish"),
        fixture(3210, "writer", "/usr/bin/fish"),
        fixture(3210, "reader", "/usr/bin/zsh"),
    ] {
        assert_eq!(plan().reconcile(Ok(()), Ok(other)).err(), Some(Unverified));
    }
    for error in [Failed, TimedOut, Unverified] {
        assert_eq!(
            plan().reconcile(Err(error), Ok(before())).err(),
            Some(error)
        );
        assert_eq!(
            plan().reconcile(Err(error), Ok(changed())).err(),
            Some(Unverified)
        );
    }
    assert_eq!(
        plan().reconcile(Ok(()), Err(Unreadable)).err(),
        Some(Unverified)
    );
    for error in [
        MissingHelper,
        Changed,
        Locked,
        PrivateState,
        Cancelled,
        Denied,
    ] {
        assert_eq!(
            plan().reconcile(Err(error), Err(Unreadable)).err(),
            Some(error)
        );
    }
}

#[test]
fn polkit_and_helper_errors_keep_their_distinct_meaning_without_diagnostics() {
    for (code, error) in [
        (126, Cancelled),
        (127, Denied),
        (64, MissingHelper),
        (65, Changed),
        (66, PrivateState),
        (67, Locked),
        (69, MissingHelper),
        (70, Denied),
        (71, TimedOut),
        (72, Unverified),
        (73, Failed),
        (255, Failed),
    ] {
        assert_eq!(
            classify(PkexecError::from_exit(code, "sensitive diagnostic")),
            error
        );
    }
    assert_eq!(classify(PkexecError::NotFound), MissingHelper);
    assert_eq!(
        classify(PkexecError::TimedOut {
            timeout_secs: 45,
            label: "login shell".into()
        }),
        TimedOut
    );
}
