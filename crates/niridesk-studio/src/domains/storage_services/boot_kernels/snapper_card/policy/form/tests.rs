//! Exercise the native editor in both locales, with no filesystem or bus.
use super::*;
use Field::*;

fn sample(field: Field) -> Option<&'static str> {
    match field {
        Quarterly => None,
        Regular => Some("2-15"),
        EmptyAge => Some("86400"),
        NumberAge => Some("61"),
        _ => Some(match field.kind() {
            Kind::Switch => "yes",
            Kind::Count => "7",
            Kind::Seconds => "3600",
        }),
    }
}

#[test]
fn controls_round_trip_exact_values_and_keep_foreign_fields_unmodified() {
    crate::run_on_adw_test_thread(|| {
        for loc in UiLocale::ALL {
            let form = build(loc, sample, &Timers::default(), true, false, true);
            assert!(form.save.is_sensitive() && !form.undo.is_sensitive());
            let draft = form.fields.draft().unwrap();
            assert_eq!(draft.len(), 14);
            assert!(!draft.iter().any(|(key, _)| *key == Quarterly));
            for (field, value) in draft {
                assert_eq!(sample(field), Some(value.as_str()));
            }
            let width = form.widget.measure(gtk4::Orientation::Horizontal, -1).0;
            eprintln!("snapper policy {loc:?} min={width}px");
            assert!((1..=480).contains(&width));
            let get = |key| {
                &form
                    .fields
                    .0
                    .iter()
                    .find(|(field, _)| *field == key)
                    .unwrap()
                    .1
            };
            let Input::Age(age, units) = get(TimelineAge) else {
                panic!()
            };
            assert_eq!((age.text().as_str(), units.selected()), ("1", 2));
            age.set_text("3");
            units.set_selected(3);
            assert_eq!(get(TimelineAge).read(TimelineAge).unwrap(), "259200");
            age.set_text("1000000");
            assert_eq!(form.fields.draft().err(), Some(Issue::Invalid(TimelineAge)));
            age.set_text("1");
            let Input::Count(entry) = get(Regular) else {
                panic!()
            };
            entry.set_text("9-2");
            assert_eq!(form.fields.draft().err(), Some(Issue::Invalid(Regular)));
            let Input::Toggle(toggle) = get(Automatic) else {
                panic!()
            };
            toggle.set_active(false);
            assert_eq!(get(Automatic).read(Automatic).unwrap(), "no");
        }
    });
}

#[test]
fn read_only_disables_controls_and_both_actions() {
    crate::run_on_adw_test_thread(|| {
        for loc in UiLocale::ALL {
            let form = build(loc, sample, &Timers::default(), false, true, true);
            assert!(!form.save.is_sensitive() && !form.undo.is_sensitive());
            for (_, input) in form.fields.0 {
                match input {
                    Input::Toggle(t) => assert!(!t.is_sensitive()),
                    Input::Count(e) => assert!(!e.is_sensitive()),
                    Input::Age(e, u) => assert!(!e.is_sensitive() && !u.is_sensitive()),
                }
            }
        }
    });
}
