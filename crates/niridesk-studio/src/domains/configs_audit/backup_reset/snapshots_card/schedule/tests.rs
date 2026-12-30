//! Exercise disclosure, data binding and the cancel-first confirmation in
//! both languages. Synthetic data only, without a real desktop or timer.

use super::*;
use niridesk_design::validate_single_language_copy;
use niridesk_sys::SnapshotFrequency;

#[test]
fn all_schedule_modes_show_exact_localized_terms() {
    for l in UiLocale::ALL {
        for frequency in controls::MODES {
            for days in [0, 30, 3650] {
                let plan = SnapshotSchedule {
                    frequency,
                    max_days: days,
                    weekday: 7,
                    hour: 23,
                    minute: 59,
                    ..Default::default()
                };
                let body = copy::review(l, plan);
                assert_eq!(validate_single_language_copy(l, &body), Ok(()), "{body}");
                if plan.enabled() {
                    assert!(body.contains("59"));
                }
                if frequency == SnapshotFrequency::Weekly {
                    assert!(body.contains(copy::weekdays(l)[6]));
                }
            }
        }
    }
}

#[test]
fn changing_frequency_keeps_custom_values_and_limits_the_width() {
    crate::run_on_adw_test_thread(move || {
        for l in UiLocale::ALL {
            let mut v = SnapshotSchedule {
                minute: 17,
                hour: 8,
                weekday: 7,
                keep: 90,
                max_days: 3650,
                ..Default::default()
            };
            let (panel, fields) = controls::build(l, v);
            for (i, frequency) in controls::MODES.into_iter().enumerate() {
                fields.frequency.set_selected(i as u32);
                v.frequency = frequency;
                assert_eq!(fields.values(), Some(v));
                let w = panel.measure(gtk4::Orientation::Horizontal, -1).0;
                assert!(w <= 540, "schedule width {w}");
                let confirm = confirm(l, false, v);
                assert_eq!(confirm.default_response().as_deref(), Some("cancel"));
                assert_eq!(confirm.close_response().as_str(), "cancel");
            }
            fields.days.set_value(0.);
            fields.changed.set_active(false);
            fields.keep.set_value(1.);
            let v = fields.values().unwrap();
            assert_eq!(v.keep, 1);
            assert_eq!(v.max_days, 0);
            assert!(!v.changes_only);
        }
    });
}
