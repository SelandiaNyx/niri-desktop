//! Exercise both languages with a synthetic device range. These widgets
//! have no controller and never open a sound server or touch real devices.
use super::*;
use niridesk_design::validate_single_language_copy;

fn collect(root: &gtk4::Widget, buttons: &mut Vec<gtk4::ToggleButton>) {
    if let Some(b) = root.downcast_ref::<gtk4::ToggleButton>() {
        buttons.push(b.clone())
    }
    let mut child = root.first_child();
    while let Some(c) = child {
        collect(&c, buttons);
        child = c.next_sibling();
    }
}

#[test]
fn clock_buttons_reflect_only_known_values_and_disconnect_cleanly() {
    crate::run_on_adw_test_thread(|| {
        for loc in UiLocale::ALL {
            let events = Rc::new(Cell::new(0));
            let counter = events.clone();
            let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
            let list = crate::domains::build_list();
            let ui = Controls::new(loc, &actions, &list, move |_| {
                counter.set(counter.get() + 1)
            });
            let mut buttons = Vec::new();
            collect(list.upcast_ref(), &mut buttons);
            assert_eq!(buttons.len(), 4);
            ui.render(None, false, false, None);
            assert!(buttons.iter().all(|b| !b.is_sensitive() && !b.is_active()));
            assert!(ui.reload.upgrade().unwrap().is_sensitive());
            assert!(!ui.undo.upgrade().unwrap().is_visible());
            let mut data = Summary {
                configured: 256,
                forced: Some(96),
                rate: 44100,
                bounds: (64, 512),
                undo: true,
            };
            ui.render(Some(data), false, false, None);
            assert!(buttons.iter().all(|b| !b.is_active()));
            assert!(
                buttons[0].is_sensitive()
                    && buttons[2].is_sensitive()
                    && !buttons[3].is_sensitive()
            );
            assert!(ui.label.upgrade().unwrap().text().contains("96"));
            assert!(ui.undo.upgrade().unwrap().is_sensitive());
            data.forced = Some(512);
            ui.render(Some(data), false, true, None);
            assert!(buttons[2].is_active());
            assert!(buttons.iter().all(|b| !b.is_sensitive()));
            assert!(!ui.undo.upgrade().unwrap().is_visible());
            data.forced = None;
            ui.render(Some(data), true, false, None);
            assert!(buttons[0].is_active());
            assert!(buttons.iter().all(|b| !b.is_sensitive()));
            assert!(!ui.reload.upgrade().unwrap().is_sensitive());
            ui.render(Some(data), false, false, None);
            assert_eq!(events.get(), 0);
            buttons[2].set_active(true);
            assert_eq!(events.get(), 1);
            for error in [
                ClockIssue::Changed,
                ClockIssue::Unconfirmed,
                ClockIssue::Unavailable,
                ClockIssue::Busy,
                ClockIssue::Unsupported,
                ClockIssue::Invalid,
                ClockIssue::Unchanged,
            ] {
                let text = message(error, loc);
                assert_eq!(validate_single_language_copy(loc, text), Ok(()));
                ui.render(None, false, false, Some(text));
                assert!(buttons.iter().all(|b| !b.is_sensitive() && !b.is_active()));
                assert_eq!(ui.label.upgrade().unwrap().text(), text);
            }
            let min = list.measure(gtk4::Orientation::Horizontal, -1).0;
            eprintln!("clock {loc:?} min={min}");
            assert!((1..=480).contains(&min));
            for undo in [false, true] {
                let dialog = confirmation(loc, None, Some(96), undo);
                assert_eq!(dialog.default_response().as_deref(), Some("cancel"));
                assert_eq!(dialog.close_response(), "cancel");
                assert!(dialog.body().contains("96"));
                assert_eq!(
                    validate_single_language_copy(loc, dialog.body().as_str()),
                    Ok(())
                );
            }
            drop((buttons, list, actions));
            assert!(ui.label.upgrade().is_none() && ui.undo.upgrade().is_none());
            ui.render(Some(data), false, false, None);
            assert_eq!(events.get(), 1);
        }
    });
}
