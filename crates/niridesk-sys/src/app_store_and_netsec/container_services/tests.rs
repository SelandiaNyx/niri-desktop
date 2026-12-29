//! Synthetic manager records only. Verify that undo, user-scope checks
//! and readback stay bound to the reviewed incarnation of a manager.

use super::*;
use niridesk_config::services::container::{self, Endpoint, Monitor};

struct Fixture {
    running: bool,
    enabled: bool,
    epoch: u32,
}

impl Monitor for Fixture {
    fn query(&mut self, endpoint: Endpoint, args: &[&str]) -> container::Result<String> {
        let user = endpoint == Endpoint::User;
        let unit = if user {
            "waydroid-session.service"
        } else {
            "waydroid-container.service"
        };
        assert_eq!(args, ["show", "--all", container::SHOW, "--", unit]);
        let (phase, sub, pid) = if self.running {
            ("active", "running", 24)
        } else {
            ("inactive", "dead", 0)
        };
        let enable = if self.enabled { "enabled" } else { "disabled" };
        Ok(format!(
            "Id={unit}\nLoadState=loaded\nActiveState={phase}\nSubState={sub}\nUnitFileState={enable}\nJob=\nMainPID={pid}\nInvocationID=00112233445566770011223344556677\nStateChangeTimestampMonotonic={}\nFragmentPath=/usr/lib/systemd/system/{unit}\nDropInPaths=\nTransient=no\nNeedDaemonReload=no\nTriggers=\nTriggeredBy=\nRequires=basic.target\nWants=\nBoundBy=\nRequiredBy=\nConsistsOf=\nPropagatesStopTo=\nConflicts=shutdown.target\n",
            self.epoch
        ))
    }
    fn docker_idle(&mut self, _: u32) -> container::Result<String> {
        panic!("unexpected workload request")
    }
}

fn state(running: bool, enabled: bool, user: bool, epoch: u32) -> Result<Arc<Inventory>> {
    Ok(Arc::new(container::read(
        &mut Fixture {
            running,
            enabled,
            epoch,
        },
        Kind::Waydroid,
        user,
    )?))
}
fn report(running: bool, enabled: bool) -> Report {
    Report {
        kind: Kind::Waydroid,
        system: state(running, enabled, false, 42),
        user: state(false, false, true, 5),
        socket: Ok(None),
        helper: true,
        receipt: None,
    }
}

#[test]
fn no_system_start_behind_an_active_configured_or_unknown_user_manager() {
    let mut view = report(false, false);
    for alternative in [
        state(true, false, true, 7),
        state(false, true, true, 7),
        Err(Reason::Unavailable.into()),
    ] {
        view.user = alternative;
        for field in Field::ALL {
            assert!(view.change(field).is_err());
        }
    }
    view.user = state(false, false, true, 7);
    view.socket = Ok(Some((5, 3)));
    assert_eq!(
        view.change(Field::Runtime).err(),
        Some(Reason::Alternative.into())
    );
    view.socket = Err(Reason::Unavailable.into());
    assert!(view.change(Field::Startup).is_err());
    view.system = state(true, true, false, 12);
    assert!(!view.change(Field::Startup).unwrap().enable());
}

#[test]
fn same_displayed_status_is_not_proof_of_the_same_service_or_endpoint() {
    let mut view = report(false, false);
    let start = view.change(Field::Runtime).unwrap();
    assert!(start.matches(&view));
    view.system = state(false, false, false, 43);
    assert!(!start.matches(&view));
    view.system = state(false, false, false, 42);
    view.socket = Ok(Some((50, 8)));
    assert!(!start.matches(&view));
    view.socket = Ok(None);
    view.helper = false;
    assert_eq!(view.change(Field::Runtime).err(), Some(Issue::Denied));
}

#[test]
fn readback_requires_the_selected_facet_and_preserves_user_scope() {
    let view = report(false, false);
    let start = view.change(Field::Runtime).unwrap();
    let enable = view.change(Field::Startup).unwrap();
    let mut started = report(true, false);
    assert!(start.observed(&started));
    assert!(!start.observed(&report(true, true)));
    assert!(!enable.observed(&started));
    assert!(enable.observed(&report(false, true)));
    started.user = state(true, false, true, 8);
    assert!(!start.observed(&started));
    started.user = state(false, false, true, 5);
    started.socket = Ok(Some((4, 42)));
    assert!(!start.observed(&started));
}

#[test]
fn startup_receipts_are_not_runtime_inverses_or_permission_to_change_a_different_state() {
    let mut view = report(true, true);
    view.receipt = Some(Action::Disable);
    let inverse = view.startup_undo().unwrap();
    assert_eq!(inverse.field(), Field::Startup);
    assert!(!inverse.enable());
    for obsolete in [None, Some(Action::Stop), Some(Action::Enable)] {
        view.receipt = obsolete;
        assert!(view.startup_undo().is_none());
        assert!(!inverse.matches(&view));
    }
}

#[test]
fn cancellation_timeout_and_skipped_jobs_never_render_as_success() {
    assert_eq!(Issue::from(ServiceError::Cancelled), Issue::Cancelled);
    assert_eq!(Issue::from(ServiceError::Timeout), Issue::Unverified);
    assert_eq!(Issue::from(ServiceError::Skipped), Issue::Skipped);
    assert_eq!(Issue::from(ServiceError::Changed), Reason::Changed.into());
}
