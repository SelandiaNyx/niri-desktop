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
use super::super::autostart_controls::LoginControl;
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
            } else if state.ready.get() && !unsupported {
                LoginControl {
                    id: &app.desktop_id,
                    title: &app_title,
                    entry: entry.as_ref(),
                    app: Some(app),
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
