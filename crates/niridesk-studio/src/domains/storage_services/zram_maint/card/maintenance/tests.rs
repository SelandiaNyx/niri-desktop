//! Synthetic switches and localized advice. No runtime is initialized:
//! these tests cannot query a service, request a grant or inspect disks.

use super::*;
use niridesk_design::validate_single_language_copy;

#[test]
fn every_effect_warns_about_the_actual_job_in_both_languages() {
    for loc in UiLocale::ALL {
        for issue in [
            Issue::Missing,
            Issue::Unavailable,
            Issue::PairedStartup,
            Issue::Linked,
            Issue::Custom,
            Issue::Competing,
            Issue::Busy,
            Issue::Failed,
            Issue::Changed,
            Issue::Cancelled,
            Issue::Denied,
            Issue::Unconfirmed,
            Issue::Snapshot,
        ] {
            let text = messages::issue(issue, loc);
            assert_eq!(validate_single_language_copy(loc, text), Ok(()), "{text}");
        }
        for kind in [Kind::Memory, Kind::Trim] {
            for text in [messages::name(kind, loc), messages::description(kind, loc)] {
                assert_eq!(validate_single_language_copy(loc, text), Ok(()), "{text}");
            }
            for field in [Field::Running, Field::Startup] {
                for value in [true, false] {
                    let step = messages::transition(field, value, loc);
                    assert!(step.contains('→'));
                    assert_eq!(validate_single_language_copy(loc, step), Ok(()));
                    for listener in [true, false] {
                        let text = messages::impact(kind, field, value, listener, loc);
                        assert_eq!(validate_single_language_copy(loc, text), Ok(()), "{text}");
                        if kind == Kind::Trim {
                            assert!(text.contains(tr(loc, "整理", "trim")));
                        } else if field == Field::Running && value {
                            assert!(text.contains(tr(loc, "应用", "applications")));
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn both_controls_restore_the_reviewed_value_without_reentrant_writes_or_leaks() {
    crate::run_on_adw_test_thread(|| {
        for loc in UiLocale::ALL {
            for kind in [Kind::Memory, Kind::Trim] {
                let row = layout::row(kind, loc);
                let guard = Rc::new(Cell::new(false));
                let calls = Rc::new(Cell::new(0));
                let weak = Rc::downgrade(&calls);
                row.root.set_visible(false);
                for widget in [&row.running, &row.startup] {
                    assert!(!widget.is_sensitive());
                    assert!(!widget.get_visible());
                    let placeholder = widget.next_sibling().unwrap();
                    assert!(placeholder.get_visible());
                    widget.set_visible(true);
                    assert!(!placeholder.get_visible());
                    let calls = Rc::clone(&calls);
                    let guard = Rc::clone(&guard);
                    widget.connect_state_set(move |switch, want| {
                        if guard.get() {
                            return glib::Propagation::Proceed;
                        }
                        calls.set(calls.get() + 1);
                        switch_value(switch, &guard, !want);
                        glib::Propagation::Stop
                    });
                }
                row.root.set_visible(true);
                switch_value(&row.running, &guard, true);
                switch_value(&row.startup, &guard, false);
                assert_eq!(calls.get(), 0);
                row.running.set_active(false);
                row.startup.set_active(true);
                assert_eq!(calls.get(), 2);
                assert!(row.running.is_active() && !row.startup.is_active());
                row.undo.set_visible(true);
                row.feedback.set_visible(true);
                row.feedback
                    .set_text(messages::issue(Issue::Unconfirmed, loc));
                row.hint.set_visible(true);
                row.hint
                    .set_text(messages::issue(Issue::PairedStartup, loc));
                let width = row.root.measure(gtk4::Orientation::Horizontal, -1).0;
                eprintln!("maintenance {kind:?} {loc:?} width {width}px");
                assert!(width > 0 && width <= 440);
                drop(calls);
                drop(row);
                assert!(weak.upgrade().is_none());
            }
        }
    });
}
