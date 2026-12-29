//! Synthetic GTK state only. No Studio runtime, system probes, helper,
//! shell, D-Bus, real prompts or account data are needed here.

use super::*;
use crate::domains::appearance::identity_account::user_account_card::layout;
use niridesk_sys::UserAccountInfo;

#[test]
fn a_confirmation_owns_one_generation_and_cannot_be_replayed() {
    let gate = Gate::default();
    let first = gate.begin().unwrap();
    assert!(gate.ready(first));
    assert!(gate.begin().is_none());
    gate.active.take();
    assert!(!gate.ready(first));
    let next = gate.begin().unwrap();
    assert_ne!(first, next);
    assert!(!gate.ready(first) && gate.ready(next));
    gate.active.take();
    gate.next.set(u64::MAX);
    assert!(gate.begin().is_none());
}

#[test]
fn errors_have_distinct_single_language_copy() {
    use LoginShellError::*;
    for loc in UiLocale::ALL {
        let mut labels = std::collections::BTreeSet::new();
        for error in [
            Unsupported,
            Unreadable,
            InvalidSelection,
            MissingHelper,
            Changed,
            Cancelled,
            Denied,
            Locked,
            PrivateState,
            TimedOut,
            Unverified,
            Failed,
        ] {
            let text = explanation(loc, error);
            assert!(labels.insert(text));
            assert_eq!(
                niridesk_design::validate_single_language_copy(loc, text),
                Ok(()),
                "{text}"
            );
        }
    }
}

fn sample() -> UserAccountInfo {
    UserAccountInfo {
        username: "alex".into(),
        uid: 2102,
        real_name: "Alex".into(),
        login_shell: "/bin/sh".into(),
        available_shells: vec!["/bin/sh".into(), "/usr/bin/fish".into()],
        groups: vec!["users".into(), "wheel".into()],
        is_admin_wheel: true,
    }
}

#[test]
fn shell_controls_are_safe_bounded_and_independent_of_greeter_refresh() {
    crate::run_on_adw_test_thread(|| {
        for loc in UiLocale::ALL {
            let mut sample = sample();
            let widgets = layout::build_card_layout(false, loc);
            let identity = apply::identity(loc, &widgets);
            let greeter = widgets.greeter.projection(false, loc);
            let available = niridesk_sys::greeter_wallpaper::Status {
                greeter: true,
                helper: true,
                decoder: true,
                file: Ok(false),
            };
            let controls = Controls::new(&widgets);
            assert!(!widgets.apply_shell_btn.is_sensitive());
            assert!(!widgets.undo_shell_btn.is_visible());
            assert!(!widgets.greeter.sync.is_sensitive());
            identity(&sample);
            assert_eq!(widgets.uid_val_lbl.text().as_str(), "2102");
            assert_eq!(widgets.shell_val_lbl.text().as_str(), "/bin/sh");
            assert!(widgets.shell_val_lbl.has_css_class("nd-user-content"));
            let paths = ["/usr/bin/fish", "/bin/sh"];
            controls.display("/bin/sh", &paths);
            controls.sync(false, true, false, false);
            assert_eq!(controls.selected(), Some(1));
            assert!(widgets.shell_dropdown.is_sensitive());
            assert!(!widgets.apply_shell_btn.is_sensitive());
            widgets.shell_dropdown.set_selected(0);
            controls.sync(false, true, true, true);
            assert_eq!(controls.selected(), Some(0));
            assert!(widgets.apply_shell_btn.is_sensitive());
            assert!(widgets.undo_shell_btn.is_visible() && widgets.undo_shell_btn.is_sensitive());
            controls.sync(true, true, true, true);
            assert!(!widgets.shell_dropdown.is_sensitive());
            assert!(!widgets.reload_shell_btn.is_sensitive());
            assert!(!widgets.undo_shell_btn.is_sensitive());
            assert!(!widgets.apply_shell_btn.is_sensitive());
            // A late wallpaper refresh cannot carry a stale shell or identity.
            sample.login_shell = "/usr/bin/zsh".into();
            sample.uid = 3103;
            greeter(available);
            assert!(widgets.greeter.sync.is_sensitive());
            assert_eq!(widgets.uid_val_lbl.text().as_str(), "2102");
            assert_eq!(widgets.shell_val_lbl.text().as_str(), "/bin/sh");
            assert_eq!(controls.selected(), Some(0));
            assert!(!widgets.apply_shell_btn.is_sensitive());
            controls.sync(false, true, false, true);
            let (min, _, _, _) = widgets.card.measure(gtk4::Orientation::Horizontal, -1);
            assert!(min <= 728, "{loc:?}: min={min}");
            controls.display("/usr/bin/custom", &paths);
            controls.sync(false, true, true, true);
            assert_eq!(controls.selected(), None);
            assert!(!widgets.shell_dropdown.is_sensitive());
            assert!(!widgets.apply_shell_btn.is_sensitive());
            assert!(!widgets.undo_shell_btn.is_visible());
            assert!(widgets.reload_shell_btn.is_sensitive());
            sample.groups = (0..512).map(|i| format!("group-{i}")).collect();
            identity(&sample);
            assert!(widgets.groups_flow.child_at_index(32).is_some());
            assert!(widgets.groups_flow.child_at_index(33).is_none());
            let read_only = layout::build_card_layout(true, loc);
            read_only.greeter.projection(true, loc)(available);
            let locked = Controls::new(&read_only);
            locked.display("/bin/sh", &paths);
            locked.sync(false, false, true, true);
            assert!(!read_only.shell_dropdown.is_sensitive());
            assert!(!read_only.apply_shell_btn.is_sensitive());
            assert!(!read_only.undo_shell_btn.is_visible());
            assert!(!read_only.greeter.sync.is_sensitive());
            assert!(read_only.reload_shell_btn.is_sensitive());
            for undo in [false, true] {
                let dialog = confirmation(loc, "alex", 2102, "/bin/sh", "/usr/bin/fish", undo);
                assert_eq!(dialog.default_response().as_deref(), Some("cancel"));
                assert_eq!(dialog.close_response().as_str(), "cancel");
                assert_eq!(
                    niridesk_design::validate_single_language_copy(loc, &dialog.body()),
                    Ok(())
                );
                let label = dialog
                    .extra_child()
                    .unwrap()
                    .downcast::<gtk4::Label>()
                    .unwrap();
                assert!(label.has_css_class("nd-user-content"));
                for visible in ["alex", "2102", "/bin/sh", "/usr/bin/fish"] {
                    assert!(label.text().contains(visible));
                }
            }
            let weak = widgets.card.downgrade();
            drop(widgets);
            assert!(weak.upgrade().is_none());
            identity(&sample);
            greeter(available);
            controls.display("/bin/sh", &paths);
            eprintln!("LOGIN_SHELL_GTK_COMPLETED {loc:?} min={min}");
        }
    });
}
