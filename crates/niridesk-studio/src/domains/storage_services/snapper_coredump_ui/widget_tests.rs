//! In-memory UI and state fixtures. No CLI, account, journal, snapshot,
//! desktop or authenticated helper is consulted by these checks.

use super::*;
use niridesk_design::validate_single_language_copy;
use niridesk_sys::os_convergence::{CoredumpError, SnapshotIssue};

#[test]
fn concurrent_submission_and_stale_completion_cannot_arm_a_second_write() {
    let gate = Gate::default();
    let first = gate.start().unwrap();
    assert!(gate.start().is_none());
    assert!(!gate.finish(first + 1));
    assert!(gate.finish(first));
    let second = gate.start().unwrap();
    assert!(!gate.finish(first));
    assert!(gate.current(second));
    assert!(gate.finish(second));
}

#[test]
fn state_messages_and_summary_remain_single_language() {
    for loc in UiLocale::ALL {
        let summary = coredump_list::summary(loc, 1797768944000000, 1847, 11, 65536);
        assert!(summary.contains("1847") && summary.contains("65536"));
        assert!(!summary.contains('/') && !summary.contains("UID"));
        for text in [
            summary.as_str(),
            idle_message(loc),
            snapper_list::recovery_hint(loc, true, false),
            snapper_list::recovery_hint(loc, false, false),
            snapper_list::recovery_hint(loc, true, true),
        ] {
            assert_eq!(validate_single_language_copy(loc, text), Ok(()), "{text}");
        }
        for error in [
            SnapshotIssue::Missing,
            SnapshotIssue::Cancelled,
            SnapshotIssue::AuthFailed,
            SnapshotIssue::CreateUnconfirmed,
            SnapshotIssue::InvalidDescription,
            SnapshotIssue::Protected,
            SnapshotIssue::InvalidReport,
            SnapshotIssue::Changed,
            SnapshotIssue::TimedOut,
            SnapshotIssue::UnverifiedSource,
            SnapshotIssue::Unavailable,
            SnapshotIssue::ListUnavailable,
            SnapshotIssue::Private,
        ] {
            let text = actions::error_text(loc, &error);
            assert_eq!(validate_single_language_copy(loc, text), Ok(()), "{text}");
        }
        for error in [
            CoredumpError::Missing,
            CoredumpError::Unavailable,
            CoredumpError::TooMany,
            CoredumpError::Changed,
            CoredumpError::Cancelled,
            CoredumpError::AuthFailed,
            CoredumpError::HelperMissing,
            CoredumpError::Unconfirmed,
        ] {
            let text = coredump_list::error_text(loc, error);
            assert_eq!(validate_single_language_copy(loc, text), Ok(()), "{text}");
        }
    }
}

#[test]
fn idle_layout_review_and_pagination_stay_narrow_and_release_their_rows() {
    crate::run_on_adw_test_thread(|| {
        for loc in UiLocale::ALL {
            let ui = layout::build_card_layout(loc, true);
            assert!(ui.refresh.is_sensitive() && ui.load_cores.is_sensitive());
            assert!(!ui.undo.is_sensitive() && !ui.undo.is_visible());
            assert!(!ui.snapshots.is_visible() && !ui.diffs.is_visible() && !ui.cores.is_visible());
            let choices = [
                config_choice(0, &"w".repeat(64)),
                config_choice(1, &"w".repeat(63)),
            ];
            assert_ne!(choices[0], choices[1]);
            ui.dropdown
                .set_model(Some(&gtk4::StringList::new(&[&choices[0], &choices[1]])));
            ui.cfg_row.set_visible(true);
            ui.cfg_scope.set_text(&"w".repeat(128));
            ui.cfg_scope.set_visible(true);
            let min = ui.card.measure(gtk4::Orientation::Horizontal, -1).0;
            let height = ui.card.measure(gtk4::Orientation::Vertical, 480).0;
            let review = actions::review_pane(loc, &"text".repeat(513), &"/path".repeat(80));
            let review_min = review.measure(gtk4::Orientation::Horizontal, -1).0;
            eprintln!("snapshots {loc:?} min={min}px h480={height}px review={review_min}px");
            assert!((1..=480).contains(&min) && (1..=410).contains(&review_min));
            let parent = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
            let weak = parent.downgrade();
            pager::populate(&parent, (0..37).collect(), 12, loc, |n, b| {
                b.append(&gtk4::Label::new(Some(&n.to_string())))
            });
            let first = || {
                parent
                    .first_child()
                    .unwrap()
                    .downcast::<gtk4::Label>()
                    .unwrap()
                    .text()
                    .to_string()
            };
            assert_eq!(first(), "0");
            let next = || {
                parent
                    .last_child()
                    .unwrap()
                    .last_child()
                    .unwrap()
                    .downcast::<gtk4::Button>()
                    .unwrap()
                    .emit_clicked()
            };
            next();
            assert_eq!(first(), "12");
            next();
            next();
            assert_eq!(first(), "36");
            drop(parent);
            assert!(weak.upgrade().is_none());
        }
    });
}
