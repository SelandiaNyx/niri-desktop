//! GTK-only synthetic tests of all input modes, absent authorization,
//! cancellation defaults and the difference between saved and live cadence.

use super::*;
use niridesk_sys::os_convergence::snapper_policy::Cadence;

#[test]
fn clock_choices_roundtrip_and_untrusted_installations_keep_preview_only() {
    crate::run_on_adw_test_thread(|| {
        for loc in UiLocale::ALL {
            let saved = Schedule::Weekly {
                weekday: Weekday::Sunday,
                hour: 23,
                minute: 59,
            };
            let form = form::build(loc, Some(saved), true, true);
            let fields = &form.fields;
            assert_eq!(fields.value(), Ok(saved));
            assert_eq!(
                fields.expression.text().as_str(),
                "OnCalendar=Sun *-*-* 23:59:00"
            );
            assert!(!form.save.is_sensitive() && form.undo.is_sensitive());
            let width = form.widget.measure(gtk4::Orientation::Horizontal, -1).0;
            eprintln!("snapper schedule {loc:?} min={width}px");
            assert!((1..=480).contains(&width));
            fields.weekday.set_selected(2);
            fields.hour.set_selected(6);
            fields.minute.set_selected(5);
            assert_eq!(
                fields.expression.text().as_str(),
                "OnCalendar=Wed *-*-* 06:05:00"
            );
            assert!(form.save.is_sensitive());
            fields.mode.set_selected(2);
            assert_eq!(fields.value(), Ok(Schedule::Daily { hour: 6, minute: 5 }));
            assert_eq!(
                fields.expression.text().as_str(),
                "OnCalendar=*-*-* 06:05:00"
            );
            fields.mode.set_selected(1);
            assert_eq!(fields.value(), Ok(Schedule::Hourly { minute: 5 }));
            assert_eq!(
                fields.expression.text().as_str(),
                "OnCalendar=*-*-* *:05:00"
            );
            // DropDown ignores an out-of-range selection on a populated
            // model. Removing its choices actually invalidates selection.
            fields.minute.set_model(Some(&gtk4::StringList::new(&[])));
            assert_eq!(fields.value(), Err(Problem::Invalid));
            assert!(!form.save.is_sensitive());
            fields.mode.set_selected(0);
            assert_eq!(fields.value(), Ok(Schedule::Default));
            assert_eq!(fields.expression.text().as_str(), "OnCalendar=hourly");
            assert!(form.save.is_sensitive());
            for origin in [None, Some(saved)] {
                let local = form::build(loc, origin, false, true);
                local.fields.mode.set_selected(1);
                local.fields.minute.set_selected(17);
                assert_eq!(
                    local.fields.expression.text().as_str(),
                    "OnCalendar=*-*-* *:17:00"
                );
                assert!(!local.save.is_sensitive() && !local.undo.is_sensitive());
            }
        }
    });
}

#[test]
fn restore_and_save_require_explicit_consent_and_keep_stopped_timers_distinct() {
    crate::run_on_adw_test_thread(|| {
        for loc in UiLocale::ALL {
            let from = Schedule::Hourly { minute: 20 };
            let to = Schedule::Daily {
                hour: 12,
                minute: 50,
            };
            for undo in [false, true] {
                let dialog = confirmation(loc, from, to, undo);
                assert_eq!(dialog.default_response().as_deref(), Some("cancel"));
                assert_eq!(dialog.close_response().as_str(), "cancel");
                assert!(dialog.body().contains(activation(loc)));
            }
            let timers = Timers {
                timeline: Cadence::Stopped,
                cleanup: Cadence::IntervalMinutes(30),
                next_timeline_unix: None,
            };
            let live = text::schedule(loc, &timers);
            assert!(live.contains(tr(loc, "未运行", "Not running")));
            assert!(!live.contains("12:50"));
            let active = text::schedule(
                loc,
                &Timers {
                    timeline: Cadence::Calendar(to),
                    ..timers
                },
            );
            assert!(active.contains("12:50"));
            assert!(!active.contains("12:20"));
        }
    });
}
