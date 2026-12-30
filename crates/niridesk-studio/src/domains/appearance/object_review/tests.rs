//! Detached dialog and lifecycle tests. Changing the target only updates
//! controls. No backend worker, real user paths or session bus are needed.

use super::*;
use crate::desktop_settings::State;

#[test]
fn appearance_object_dialogs_require_explicit_target_and_confirmation() {
    crate::run_on_adw_test_thread(|| {
        for loc in UiLocale::ALL {
            for key in [
                Key::Font,
                Key::Mono,
                Key::Icons,
                Key::Cursor,
                Key::Size,
                Key::Reduced,
                Key::Animations,
                Key::Contrast,
                Key::TextScale,
            ] {
                let draft = Draft { key, value: None };
                let (dialog, selection) = destination_dialog(&draft, loc);
                assert_eq!(dialog.default_response().as_deref(), Some("cancel"));
                assert!(!dialog.is_response_enabled("save"));
                let body = dialog.extra_child().unwrap();
                let width = body.measure(gtk4::Orientation::Horizontal, -1).0;
                assert!(width <= 500, "{width}");
                let picker = body
                    .first_child()
                    .unwrap()
                    .downcast::<gtk4::DropDown>()
                    .unwrap();
                for (i, option) in Target::options(key).iter().enumerate() {
                    picker.set_selected(i as u32);
                    assert_eq!(selection.get(), *option);
                    assert_eq!(
                        dialog.is_response_enabled("reset"),
                        *option == Target::Session
                    );
                }
                drop(body);
                let weak = dialog.downgrade();
                drop(dialog);
                assert!(weak.upgrade().is_none());
            }
            let mut plan = Plan::new(Target::Session, Key::Size, Mode::Save, loc);
            plan.task = Some(Task::Session {
                prior: State::fixture(Key::Size, Value::Size(24)),
                next: Some(Value::Size(32)),
            });
            assert!(!confirmation(&plan, loc, true).has_response("commit"));
            let dialog = confirmation(&plan, loc, false);
            assert!(dialog.has_response("commit"));
            assert_eq!(dialog.default_response().as_deref(), Some("cancel"));
            let width = dialog
                .extra_child()
                .unwrap()
                .measure(gtk4::Orientation::Horizontal, -1)
                .0;
            assert!(width <= 500);
            eprintln!("APPEARANCE_OBJECT_GTK_COMPLETED {loc:?} {width}");
        }
    });
}
