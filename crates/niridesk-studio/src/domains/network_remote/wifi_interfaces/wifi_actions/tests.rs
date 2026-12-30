//! Exercise actual card lifetime and multi-adapter controls with synthetic
//! labels and no network runtime. A stale response never starts a command.

use super::super::review_tests::Host;
use super::*;
use libadwaita::prelude::*;

#[test]
fn changing_visit_invalidates_the_prompt_before_a_late_response() {
    crate::run_on_adw_test_thread(|| {
        let host = Host::new();
        for loc in UiLocale::ALL {
            host.parent.set_visible(true);
            let state = Rc::new(State::default());
            state.track_visit(&host.parent);
            let epoch = state.advance();
            let field = gtk4::PasswordEntry::builder().enable_undo(false).build();
            let dialog = libadwaita::AlertDialog::builder()
                .heading(tr(loc, "临时连接", "Temporary connection"))
                .extra_child(&field)
                .build();
            dialog.add_response("cancel", tr(loc, "取消", "Cancel"));
            dialog.add_response("apply", tr(loc, "确认", "Confirm"));
            dialog.set_default_response(Some("cancel"));
            dialog.set_close_response("cancel");
            let calls = Rc::new(Cell::new(0));
            let count = calls.clone();
            state
                .prompt
                .bind(&dialog, Some(&field), move |_| count.set(count.get() + 1));
            host.show(&dialog);
            field.set_text("fixture-passphrase");
            host.parent.set_visible(false);
            assert_ne!(state.epoch.get(), epoch);
            assert!(field.text().is_empty());
            host.dismissed();
            dialog.emit_by_name::<()>("response", &[&"apply"]);
            assert_eq!(calls.get(), 0);
            eprintln!("WIFI_VISIT_GTK_COMPLETED");
        }
    });
}

#[test]
fn incomplete_or_multiple_adapters_never_select_a_global_disconnect_target() {
    crate::run_on_adw_test_thread(|| {
        for loc in UiLocale::ALL {
            let button = gtk4::Button::new();
            let a = ("Shared", "adapter-a");
            let b = ("Shared", "adapter-b");
            for (partial, active, expected) in [
                (false, vec![], Ok(None)),
                (false, vec![a], Ok(Some(a))),
                (false, vec![b], Ok(Some(b))),
                (false, vec![a, b], Err(Issue::DeviceSelection)),
                (false, vec![b, a], Err(Issue::DeviceSelection)),
                (true, vec![a], Err(Issue::Incomplete)),
            ] {
                let target = selection::unique(partial, active.into_iter());
                assert_eq!(target, expected);
                selection::disconnect_button(&button, target.map(|v| v.is_some()), loc);
                assert_eq!(button.is_sensitive(), matches!(expected, Ok(Some(_))));
                let copy = button.tooltip_text().unwrap();
                if expected == Err(Issue::DeviceSelection) {
                    assert!(copy.contains(tr(loc, "下方", "below")));
                } else if partial {
                    assert_eq!(copy, issue(loc, Issue::Incomplete));
                }
            }
        }
    });
}
