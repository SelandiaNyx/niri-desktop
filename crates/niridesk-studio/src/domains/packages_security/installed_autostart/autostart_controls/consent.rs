//! A separate login rule can have the same title and ID as an unrelated app.
//! Review before enabling it, including Undo of a previous disable. The prompt
//! never executes the program or displays private arguments. The worker still
//! verifies the reviewed file, provider and rollback record on commit.

use super::{Action, AutostartState};
use gtk4::prelude::*;
use libadwaita::prelude::{AlertDialogExt, AlertDialogExtManual};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::AutostartEntry;
use std::{cell::Cell, rc::Rc};

fn description(entry: &AutostartEntry, loc: UiLocale) -> String {
    let source = if entry.uses_system_command() {
        tr(loc, "系统登录项", "System login rule")
    } else {
        tr(loc, "个人登录项", "Personal login rule")
    };
    let program = entry
        .program_name()
        .unwrap_or_else(|| tr(loc, "无法识别程序", "Unknown program"));
    let detail = tr(
        loc,
        "无法核对对应应用。下次登录时，若条件满足，将使用此登录项原有的命令和参数。现在不会运行。",
        "The matching app could not be verified. At the next login, this rule may run its original command and arguments if its conditions are met. Nothing runs now.",
    );
    format!("{source} · {program}\n{}\n\n{detail}", entry.desktop_id)
}

fn prompt(body: &str, action: Action, loc: UiLocale) -> libadwaita::AlertDialog {
    let undo = matches!(action, Action::Undo);
    let title = if undo {
        tr(
            loc,
            "撤销并恢复登录启动？",
            "Undo and restore startup at login?",
        )
    } else {
        tr(
            loc,
            "允许这个独立登录项启动？",
            "Allow this separate login rule?",
        )
    };
    let alert = libadwaita::AlertDialog::builder()
        .heading(title)
        .body(body)
        .body_use_markup(false)
        .heading_use_markup(false)
        .build();
    alert.add_css_class("nd-user-content");
    alert.add_response("cancel", tr(loc, "取消", "Cancel"));
    alert.add_response(
        "confirm",
        if undo {
            tr(loc, "撤销并恢复", "Undo and restore")
        } else {
            tr(loc, "允许启动", "Allow startup")
        },
    );
    alert.set_default_response(Some("cancel"));
    alert.set_close_response("cancel");
    alert
}

pub(super) fn guard(
    entry: &AutostartEntry,
    switch: &gtk4::Switch,
    state: &Rc<AutostartState>,
    suppress: Rc<Cell<bool>>,
    apply: Rc<dyn Fn(Action)>,
    loc: UiLocale,
) -> Rc<dyn Fn(Action)> {
    let owner = switch.downgrade();
    let state = Rc::clone(state);
    let body = description(entry, loc);
    let enabled = entry.enabled;
    let pending = Rc::new(Cell::new(false));
    Rc::new(move |action| {
        let Some(switch) = owner.upgrade().filter(|s| s.is_mapped()) else {
            return;
        };
        // A switch can animate before state-set returns. Restore its verified
        // position immediately, even for a repeated click or dismissed prompt.
        suppress.set(true);
        switch.set_active(switch.state());
        suppress.set(false);
        if pending.get() {
            return;
        }
        if enabled || matches!(action, Action::Set(false)) {
            apply(action);
            return;
        }
        pending.set(true);
        switch.set_sensitive(false);
        let pending = Rc::clone(&pending);
        let apply = Rc::clone(&apply);
        let owner = owner.clone();
        let state = Rc::clone(&state);
        let generation = state.generation.get();
        prompt(&body, action, loc).choose(
            Some(&switch),
            gtk4::gio::Cancellable::NONE,
            move |response| {
                pending.set(false);
                let Some(switch) = owner.upgrade() else {
                    return;
                };
                switch.set_sensitive(true);
                if response == "confirm"
                    && generation == state.generation.get()
                    && switch.is_mapped()
                {
                    apply(action);
                }
            },
        );
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use libadwaita::prelude::AdwWindowExt;
    use std::time::{Duration, Instant};

    #[track_caller]
    fn until(ready: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(6);
        let main = glib::MainContext::default();
        while !ready() {
            assert!(Instant::now() < end, "login prompt did not settle");
            let _ = main.iteration(false);
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn button(widget: &impl IsA<gtk4::Widget>, label: &str) -> Option<gtk4::Button> {
        let mut cursor = widget.first_child();
        while let Some(child) = cursor {
            cursor = child.next_sibling();
            if let Ok(button) = child.clone().downcast::<gtk4::Button>() {
                if button.label().as_deref() == Some(label) {
                    return Some(button);
                }
            } else if let Some(found) = button(&child, label) {
                return Some(found);
            }
        }
        None
    }

    #[test]
    fn separate_rule_reviews_guard_enable_and_undo_without_running_an_app() {
        crate::run_on_adw_test_thread(|| {
            let mut entry = super::super::tests::sample();
            entry.enabled = false;
            entry.desktop_id = "<same title>.desktop".into();
            entry.exec = "/opt/program/helper --password private-marker".into();
            for loc in UiLocale::ALL {
                let window = libadwaita::Window::builder()
                    .default_width(620)
                    .default_height(540)
                    .build();
                let switch = gtk4::Switch::new();
                window.set_content(Some(&switch));
                window.present();
                until(|| switch.is_mapped());
                let state = Rc::new(AutostartState::default());
                let count = Rc::new(Cell::new(0));
                let hits = Rc::clone(&count);
                let suppress = Rc::new(Cell::new(false));
                let apply = guard(
                    &entry,
                    &switch,
                    &state,
                    suppress.clone(),
                    Rc::new(move |_| hits.set(hits.get() + 1)),
                    loc,
                );
                let on_toggle = apply.clone();
                switch.connect_state_set(move |_, want| {
                    if suppress.get() {
                        return glib::Propagation::Proceed;
                    }
                    on_toggle(Action::Set(want));
                    glib::Propagation::Stop
                });
                for (undo, confirm, stale, hits) in [
                    (false, false, false, 0),
                    (true, true, true, 0),
                    (false, true, false, 1),
                    (true, true, false, 2),
                ] {
                    if undo {
                        apply(Action::Undo);
                    } else {
                        switch.set_active(true);
                    }
                    assert!(
                        !switch.is_sensitive(),
                        "prompt for undo={undo} confirm={confirm}"
                    );
                    until(|| window.visible_dialog().is_some_and(|v| v.is_mapped()));
                    let alert = window
                        .visible_dialog()
                        .unwrap()
                        .downcast::<libadwaita::AlertDialog>()
                        .unwrap();
                    assert_eq!(alert.default_response().as_deref(), Some("cancel"));
                    assert_eq!(alert.close_response(), "cancel");
                    assert!(!alert.is_body_use_markup() && !alert.is_heading_use_markup());
                    assert!(alert.body().contains("<same title>.desktop"));
                    assert!(alert.body().contains("helper"));
                    assert!(!alert.body().contains("private-marker"));
                    assert!(alert.measure(gtk4::Orientation::Horizontal, -1).0 <= 728);
                    assert!(!switch.is_active());
                    // A second request must not stack another confirmation.
                    apply(Action::Undo);
                    if stale {
                        state.start_scan();
                    }
                    let label = if !confirm {
                        tr(loc, "取消", "Cancel")
                    } else if undo {
                        tr(loc, "撤销并恢复", "Undo and restore")
                    } else {
                        tr(loc, "允许启动", "Allow startup")
                    };
                    button(&alert, label).unwrap().emit_clicked();
                    until(|| window.visible_dialog().is_none() && switch.is_sensitive());
                    alert.emit_by_name::<()>("response", &[&"confirm"]);
                    assert_eq!(count.get(), hits);
                }
                apply(Action::Set(false));
                assert_eq!(count.get(), 3);
                assert!(window.visible_dialog().is_none());
                switch.set_visible(false);
                assert!(!switch.is_mapped());
                apply(Action::Set(false));
                apply(Action::Undo);
                assert_eq!(count.get(), 3);
                assert!(window.visible_dialog().is_none());
                window.destroy();
                eprintln!("INDEPENDENT_LOGIN_REVIEW_MAPPED {loc:?}");
            }
        });
    }
}
