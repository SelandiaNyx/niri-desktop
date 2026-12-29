//! Headless checks for stale callbacks, bilingual status copy, and the
//! distinction between an empty local inventory and a failed engine probe.

use super::inventory_badge;
use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::LiveContainersReport;

#[test]
fn outages_partial_results_and_read_only_previews_do_not_report_zero_containers() {
    let mut report = LiveContainersReport {
        docker_installed: true,
        podman_installed: true,
        ..LiveContainersReport::default()
    };
    for loc in UiLocale::ALL {
        report.docker_daemon_reachable = false;
        report.podman_reachable = false;
        let preview = inventory_badge(&report, false, true, loc);
        let offline = inventory_badge(&report, true, false, loc);
        let pending = inventory_badge(&report, false, false, loc);
        report.podman_reachable = true;
        let partial = inventory_badge(&report, true, false, loc);
        report.docker_daemon_reachable = true;
        let empty = inventory_badge(&report, true, false, loc);
        for pending_or_unavailable in [pending, preview, offline, partial] {
            assert_ne!(pending_or_unavailable, empty);
            assert_eq!(
                validate_single_language_copy(loc, &pending_or_unavailable),
                Ok(())
            );
        }
    }
}

#[test]
fn generations_serialize_writes_and_discard_pending_dialogs_or_late_log_replies() {
    use super::super::super::helpers::Revision;
    let revision = Revision::default();
    let displayed = revision.current();
    assert!(revision.valid(displayed));
    let scan = revision.begin(displayed).unwrap();
    assert!(revision.begin(scan).is_none());
    assert!(!revision.finish(displayed));
    assert!(!revision.valid(scan));
    assert!(revision.finish(scan));
    assert!(!revision.finish(scan));
    assert!(revision.begin(displayed).is_none());
    let change = revision.begin(scan).unwrap();
    assert!(!revision.valid(scan));
    assert!(revision.finish(change));
    let readback = revision.begin(change).unwrap();
    revision.retire();
    assert!(!revision.finish(readback));
    assert!(revision.begin(readback).is_none());
}

#[test]
fn local_engine_scopes_and_errors_are_translated_without_cli_diagnostics() {
    use super::super::super::helpers::{issue_message, local_scope};
    use niridesk_sys::flatpak_containers::{ContainerIssue::*, LocalRuntime::*};
    for loc in UiLocale::ALL {
        for issue in [
            Missing,
            Offline,
            PermissionDenied,
            Remote,
            WrongRuntime,
            Failed,
            TimedOut,
            TooLarge,
            Malformed,
            Ambiguous,
            Changed,
            NotAllowed,
            Unconfirmed,
        ] {
            let text = issue_message(issue, loc);
            assert_eq!(
                validate_single_language_copy(loc, text),
                Ok(()),
                "{issue:?}: {text}"
            );
            assert!(!text.contains("sock"));
        }
        for scope in [DockerSystem, DockerUser, PodmanUser] {
            let text = local_scope(scope, loc);
            assert_eq!(
                validate_single_language_copy(loc, text),
                Ok(()),
                "{scope:?}: {text}"
            );
        }
    }
}
#[test]
fn automatic_sync_never_connects_to_container_engines() {
    use super::RefreshRequest;
    assert!(!RefreshRequest::Synchronize.probes_containers());
    assert!(RefreshRequest::Manual.probes_containers());
    assert!(RefreshRequest::AfterAction.probes_containers());
}
