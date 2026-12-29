//! Negative integration boundaries without discovery on a real machine,
//! guest activity, package manager, authorization prompt or external commands.

use super::*;

#[test]
fn absent_waydroid_is_not_a_live_or_permission_error() {
    assert_eq!(probe(&Target::Container, false), Err(Error::NotInstalled));
    assert_eq!(
        probe(&Target::package("org.App.game").unwrap(), false),
        Err(Error::NotInstalled)
    );
}

#[test]
fn desktop_requires_exact_exported_argv_and_preserves_case() {
    let id = "waydroid.org.Example.myGame.desktop";
    let args = |text: &str| {
        text.split_ascii_whitespace()
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        desktop_target("Waydroid.desktop", &args("waydroid")),
        Some(Target::Container)
    );
    assert_eq!(
        desktop_target(id, &args("/usr/bin/waydroid app launch org.Example.myGame")),
        Some(Target::package("org.Example.myGame").unwrap())
    );
    for command in [
        "waydroid",
        "waydroid app launch org.example.mygame",
        "env waydroid app launch org.Example.myGame",
        "waydroid app launch org.Example.myGame:bad",
        "custom app launch org.Example.myGame",
        "waydroid app launch org.Example.myGame --extra",
    ] {
        assert_eq!(desktop_target(id, &args(command)), None);
    }
    assert_eq!(
        desktop_target("Waydroid.desktop", &args("waydroid session stop")),
        None
    );
}

#[test]
fn cancellation_unsupported_helper_controller_and_partial_are_distinct() {
    for (code, expected) in [
        (126, Error::Cancelled),
        (127, Error::Authorization),
        (2, Error::Helper),
        (
            i32::from(Reason::Controller.code()),
            Error::Control(Reason::Controller),
        ),
        (
            i32::from(Reason::Incomplete.code()),
            Error::Control(Reason::Incomplete),
        ),
        (-1, Error::Failed),
    ] {
        assert_eq!(
            classify(PkexecError::from_exit(code, "untrusted output")),
            expected
        );
    }
    assert_eq!(classify(PkexecError::NotFound), Error::Helper);
    assert_eq!(
        classify(PkexecError::TimedOut {
            timeout_secs: 30,
            label: "test".into()
        }),
        Error::TimedOut
    );
}
