//! No real GTK, services, devices or administrator prompts. Exercise stale
//! confirmations, preview-mode isolation and translated unknown-state copy.

use super::*;
use niridesk_design::validate_single_language_copy;
use niridesk_sys::os_convergence::FirmwareService as State;

#[test]
fn preview_stale_and_parallel_actions_cannot_start_queries() {
    let gate = Gate::default();
    assert_eq!(gate.begin(0, true), None);
    let ticket = gate.begin(0, false).unwrap();
    assert_eq!(gate.begin(ticket, false), None);
    assert!(!gate.finish(0));
    assert!(gate.busy.get());
    assert!(gate.finish(ticket));
    assert!(!gate.finish(ticket));
    assert_eq!(gate.begin(0, false), None);
    assert_eq!(gate.begin(ticket, false), Some(ticket + 1));
}

#[test]
fn passive_queries_cannot_authorize_inspection_or_network_refresh() {
    for loc in UiLocale::ALL {
        assert!(Request::Passive.confirmation(loc).is_none());
        let inspect = Request::Inspect.confirmation(loc).unwrap();
        let metadata = Request::Metadata.confirmation(loc).unwrap();
        assert_ne!(inspect, metadata);
        for (title, body, accept) in [inspect, metadata] {
            for text in [title, body, accept] {
                assert_eq!(validate_single_language_copy(loc, text), Ok(()), "{text}");
            }
        }
        for error in [
            Issue::Missing,
            Issue::Canceled,
            Issue::Denied,
            Issue::Busy,
            Issue::Failed,
            Issue::TimedOut,
        ] {
            assert_eq!(
                validate_single_language_copy(loc, notice(loc, Err(error))),
                Ok(())
            );
        }
    }
}

#[test]
fn incomplete_results_never_display_an_exact_zero_upgrade_count() {
    for loc in UiLocale::ALL {
        for service in [
            State::Unavailable,
            State::NotActivatable,
            State::Stopped,
            State::Running,
            State::Ready,
            State::Changed,
            State::QueryFailed,
            State::TimedOut,
        ] {
            let mut status = FwupdStatus {
                service,
                ..Default::default()
            };
            let text = render::summary(&status, loc);
            assert_eq!(validate_single_language_copy(loc, &text), Ok(()), "{text}");
            assert!(!text.contains("0 台可升级") && !text.contains("0 with upgrades"));
            if service == State::Ready {
                status.updates_count = Some(0);
                let checked = render::summary(&status, loc);
                assert_ne!(checked, text);
                status.truncated = true;
                assert_ne!(render::summary(&status, loc), checked);
            }
        }
    }
}
