//! The login switch consumes the same scan and writer as the login list.
//! The first asynchronous scan, a package refresh and Undo can all change
//! ownership or delete a file while this sheet stays open. Rebuild only
//! this row from the current record, including its disabled state.

use gtk4::prelude::*;
use niridesk_design::tr;
use std::{cell::RefCell, rc::Rc};

use super::super::super::shared::AppControlShared;
use super::super::autostart_controls::LoginControl;
use super::super::helpers::autostart_status_caption;
use crate::domains::{app_controls::Controls, clear_box_children};

pub(super) fn build_autostart_section(
    controls: &Rc<Controls>,
    app_title: &str,
    shared: &AppControlShared,
) -> gtk4::Box {
    let card = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    card.add_css_class("nd-inset");
    let render: Rc<dyn Fn()> = {
        let controls = controls.clone();
        let app_title = app_title.to_owned();
        let state = shared.autostart.clone();
        let weak = card.downgrade();
        Rc::new(move || {
            let Some(card) = weak.upgrade() else { return };
            let (app, loc) = (&controls.app, controls.loc);
            clear_box_children(&card);
            let column = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
            column.set_hexpand(true);
            let title = gtk4::Label::new(Some(tr(loc, "登录时启动", "Start at login")));
            title.add_css_class("nd-row-title");
            title.set_xalign(0.0);
            let entry = state
                .entries
                .borrow()
                .iter()
                .find(|e| e.desktop_id == app.desktop_id)
                .cloned();
            let caption = gtk4::Label::new(Some(if state.ready.get() {
                autostart_status_caption(entry.as_ref(), loc)
            } else {
                tr(loc, "正在检查登录设置…", "Checking login settings…")
            }));
            caption.add_css_class("nd-caption");
            caption.set_xalign(0.0);
            caption.set_wrap(true);
            column.append(&title);
            column.append(&caption);
            card.append(&column);
            if state.ready.get() {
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
