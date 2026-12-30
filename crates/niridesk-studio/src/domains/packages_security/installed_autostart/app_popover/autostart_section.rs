//! The login switch consumes the same scan and writer as the login list.
//! The first asynchronous scan, a package refresh and Undo can all change
//! ownership or delete a file while this sheet stays open. Rebuild only
//! this row from the current record, including its disabled state.

use gtk4::prelude::*;
use libadwaita::prelude::AdwDialogExt;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use std::{cell::RefCell, rc::Rc};

use super::super::super::shared::AppControlShared;
use super::super::autostart_controls::{AutostartState, LoginControl, restriction_caption};
use super::super::helpers::autostart_status_caption;
use crate::domains::{
    DomainCoordinator, app_controls::Controls, clear_box_children, make_pill_button,
};

fn independent_rule(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "同名登录项的启动方式无法与此应用核对。可单独查看该规则。",
        "A login rule with this ID could not be matched to this app. Review it separately.",
    )
}

fn unsupported_launcher(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "启动参数依赖原文件，无法安全复制为登录项。",
        "Launch arguments depend on the original file and cannot be copied safely to a login rule.",
    )
}

fn creation_blocked(reason: &str, loc: UiLocale) -> &'static str {
    match reason {
        "autostart-terminal" => tr(
            loc,
            "此应用需要终端，登录服务无法保留这种启动方式。",
            "This app needs a terminal. The login service cannot preserve that launch method.",
        ),
        "autostart-bus" => tr(
            loc,
            "此应用由会话服务激活，无法安全改用备用命令。",
            "This app uses session activation. Switching to the fallback command is unsafe.",
        ),
        "autostart-activation" => tr(
            loc,
            "无法保留原有启动方式或条件，不能新建登录项。",
            "Cannot create a login rule that preserves the launch method and conditions.",
        ),
        _ => tr(
            loc,
            "无法核对启动器或已有登录项，请刷新后重试。",
            "Could not verify the launcher or login rule. Refresh and try again.",
        ),
    }
}

fn describe(card: &gtk4::Box, loc: UiLocale, text: &str) -> (gtk4::Label, gtk4::Label) {
    let column = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
    column.set_hexpand(true);
    let title = gtk4::Label::new(Some(tr(loc, "登录时启动", "Start at login")));
    title.add_css_class("nd-row-title");
    title.set_xalign(0.0);
    let caption = gtk4::Label::new(Some(text));
    caption.add_css_class("nd-caption");
    caption.set_xalign(0.0);
    caption.set_wrap(true);
    column.append(&title);
    column.append(&caption);
    card.append(&column);
    (title, caption)
}

fn rule_button(loc: UiLocale, caption: &gtk4::Label) -> gtk4::Button {
    let button = make_pill_button(tr(loc, "查看登录项", "View login rule"), false);
    button.update_relation(&[gtk4::accessible::Relation::DescribedBy(&[
        caption.upcast_ref()
    ])]);
    button
}

/// The shared catalog omits desktop conditions and activation details.
/// Inspect only the one launcher whose sheet is open, and require the same
/// version on commit. Rebuilding this row invalidates the old label handles.
fn prepare_creation(
    controls: &Rc<Controls>,
    app_title: &str,
    state: &Rc<AutostartState>,
    card: &gtk4::Box,
    title: &gtk4::Label,
    caption: &gtk4::Label,
) {
    use niridesk_sys::{SystemOpsError, autostart::AutostartCreation};
    let loc = controls.loc;
    caption.set_text(tr(loc, "正在核对启动器…", "Checking the launcher…"));
    let (card, title, caption) = (card.downgrade(), title.downgrade(), caption.downgrade());
    let state = state.clone();
    let owner = controls.clone();
    let app_title = app_title.to_owned();
    let app = controls.app.clone();
    controls.rt.spawn_on_main(
        async move { tokio::task::spawn_blocking(move || AutostartCreation::inspect(&app)).await },
        move |result| {
            let (Some(card), Some(title), Some(caption)) =
                (card.upgrade(), title.upgrade(), caption.upgrade())
            else {
                return;
            };
            if !owner.feedback.current() || !title.is_ancestor(&card) {
                return;
            }
            let preview = match result {
                Ok(Ok(preview)) => preview,
                Ok(Err(SystemOpsError::Validation(reason))) => {
                    caption.set_text(creation_blocked(&reason, loc));
                    return;
                }
                _ => {
                    caption.set_text(creation_blocked("", loc));
                    return;
                }
            };
            caption.set_text(if let Some(reason) = preview.restriction {
                restriction_caption(reason, loc)
            } else if preview.conditional {
                tr(
                    loc,
                    "开启时保留启动器原有的条件",
                    "Keeps the launcher's startup checks",
                )
            } else {
                autostart_status_caption(None, loc)
            });
            LoginControl {
                id: &owner.app.desktop_id,
                title: &app_title,
                entry: None,
                app: Some(&owner.app),
                creation: Some(preview),
                from_list: false,
                state: &state,
            }
            .append(&card, &title, &owner.rt, owner.feedback.clone(), loc);
        },
    );
}

pub(super) fn build_autostart_section(
    controls: &Rc<Controls>,
    app_title: &str,
    shared: &AppControlShared,
    coord: &DomainCoordinator,
    dialog: &libadwaita::Dialog,
) -> gtk4::Box {
    let card = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    card.add_css_class("nd-inset");
    let render: Rc<dyn Fn()> = {
        let controls = controls.clone();
        let app_title = app_title.to_owned();
        let state = shared.autostart.clone();
        let weak = card.downgrade();
        let coord = coord.clone();
        let dialog = dialog.downgrade();
        Rc::new(move || {
            let Some(card) = weak.upgrade() else { return };
            let (app, loc) = (&controls.app, controls.loc);
            clear_box_children(&card);
            let entry = state
                .entries
                .borrow()
                .iter()
                .find(|e| e.desktop_id == app.desktop_id)
                .cloned();
            let separate =
                state.ready.get() && entry.as_ref().is_some_and(|e| !e.matches_launcher(app));
            let unsupported = state.ready.get()
                && entry.is_none()
                && !niridesk_sys::AutostartEntry::supports_launcher(app);
            let (title, caption) = describe(
                &card,
                loc,
                if unsupported {
                    unsupported_launcher(loc)
                } else if separate {
                    independent_rule(loc)
                } else if state.ready.get() {
                    autostart_status_caption(entry.as_ref(), loc)
                } else {
                    tr(loc, "正在检查登录设置…", "Checking login settings…")
                },
            );
            if separate {
                let button = rule_button(loc, &caption);
                let (dialog, state, coord) = (dialog.clone(), state.clone(), coord.clone());
                let id = app.desktop_id.clone();
                let feedback = controls.feedback.clone();
                button.connect_clicked(move |_| {
                    if feedback.current()
                        && let Some(dialog) = dialog.upgrade()
                        && dialog.close()
                    {
                        state.show_rule(&id);
                        coord.navigate_to(StudioTab::PackagesSecurity, "pkg-browser");
                    }
                });
                card.append(&button);
            } else if state.ready.get()
                && !unsupported
                && entry.is_none()
                && !controls.rt.read_only_mode
            {
                prepare_creation(&controls, &app_title, &state, &card, &title, &caption);
            } else if state.ready.get() && !unsupported {
                LoginControl {
                    id: &app.desktop_id,
                    title: &app_title,
                    entry: entry.as_ref(),
                    app: Some(app),
                    creation: None,
                    from_list: false,
                    state: &state,
                }
                .append(
                    &card,
                    &title,
                    &controls.rt,
                    controls.feedback.clone(),
                    loc,
                );
            }
        })
    };
    shared.autostart.changed.observe(&render);
    render();
    let lease = RefCell::new(Some(render));
    card.connect_destroy(move |_| {
        lease.take();
    });
    card
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domains::packages_security::installed_autostart::AutostartState;

    #[test]
    fn login_review_targets_the_same_window_and_measures_both_languages() {
        crate::run_on_adw_test_thread(|| {
            let state = AutostartState::default();
            let unrelated = AutostartState::default();
            let other_tab = gtk4::Button::new();
            let other_search = gtk4::SearchEntry::new();
            unrelated.bind_list(&other_tab, &other_search);
            state.show_rule("My App.desktop");
            let tab = gtk4::Button::new();
            let search = gtk4::SearchEntry::new();
            let hits = Rc::new(std::cell::Cell::new(0));
            let count = hits.clone();
            tab.connect_clicked(move |_| count.set(count.get() + 1));
            state.bind_list(&tab, &search);
            assert_eq!(hits.get(), 1);
            assert_eq!(search.text(), "My App.desktop");
            state.show_rule("Other.desktop");
            assert_eq!(hits.get(), 2);
            assert_eq!(search.text(), "Other.desktop");
            assert!(other_search.text().is_empty());
            let weak = tab.downgrade();
            drop(tab);
            assert!(weak.upgrade().is_none());
            for loc in UiLocale::ALL {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                row.add_css_class("nd-inset");
                let (_, caption) = describe(&row, loc, independent_rule(loc));
                let button = rule_button(loc, &caption);
                row.append(&button);
                for text in [
                    independent_rule(loc),
                    unsupported_launcher(loc),
                    creation_blocked("autostart-terminal", loc),
                    creation_blocked("autostart-bus", loc),
                    creation_blocked("autostart-activation", loc),
                    creation_blocked("", loc),
                    button.label().as_deref().unwrap(),
                ] {
                    niridesk_design::validate_single_language_copy(loc, text).unwrap();
                }
                let width = row.measure(gtk4::Orientation::Horizontal, -1).0;
                eprintln!("login review {:?} min {width}", loc);
                assert!((1..=380).contains(&width));
            }
        });
    }
}
