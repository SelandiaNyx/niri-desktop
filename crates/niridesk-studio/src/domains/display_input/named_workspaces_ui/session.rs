//! Runtime rename controls. Labels can be shortened, but a mutation always
//! refers to the full reviewed ID on the selected display. An unverified
//! result drops the old choices until the user explicitly refreshes.

use super::{View, caption, copy, entry};
use crate::domains::{
    clear_box_children, make_pill_button, sanitize::sanitize_single_line,
    widgets_kit::build_compact_dropdown,
};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    NiriWorkspace,
    niri::workspace_session::{Change, Issue, ResultView, Session},
};
use std::rc::Rc;

pub(super) fn label(l: UiLocale, item: &NiriWorkspace) -> String {
    let output = item
        .output
        .as_deref()
        .map(|s| sanitize_single_line(s, 32))
        .unwrap_or_else(|| tr(l, "桌面", "Desktop").into());
    let name = item
        .name
        .as_deref()
        .map(|s| sanitize_single_line(s, 32))
        .unwrap_or_else(|| tr(l, "未命名", "Unnamed").into());
    format!("{output} · #{} · {name}", item.idx)
}

impl View {
    pub(super) fn show_session(self: &Rc<Self>, session: Option<Session>, selected: Option<u64>) {
        let Some(host) = self.transient.upgrade() else {
            return;
        };
        clear_box_children(&host);
        self.live.replace(session.clone());
        let l = self.loc;
        let Some(session) = session else {
            host.append(&caption(copy::session_error(l, Issue::Unavailable)));
            return;
        };
        let labels = session
            .list()
            .iter()
            .map(|w| label(l, w))
            .collect::<Vec<_>>();
        let menu = build_compact_dropdown(&labels, 32);
        menu.set_hexpand(true);
        menu.add_css_class("nd-user-content");
        menu.update_property(&[gtk4::accessible::Property::Label(tr(
            l,
            "选择工作区",
            "Select workspace",
        ))]);
        if let Some(index) = session
            .list()
            .iter()
            .position(|w| Some(w.id) == selected)
            .or_else(|| session.list().iter().position(|w| w.is_focused))
        {
            menu.set_selected(index as u32);
        }
        let name = entry(tr(l, "临时名称", "Temporary name"));
        let first = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        first.append(&menu);
        first.append(&name);
        let rename = make_pill_button(tr(l, "临时改名", "Rename"), true);
        let clear = make_pill_button(tr(l, "清除名称", "Clear name"), false);
        let undo = make_pill_button(tr(l, "撤销改名", "Undo rename"), false);
        actions.append(&rename);
        actions.append(&clear);
        actions.append(&undo);
        host.append(&first);
        host.append(&actions);

        let clear_weak = clear.downgrade();
        let state = session.clone();
        let update = move |menu: &gtk4::DropDown| {
            if let Some(button) = clear_weak.upgrade() {
                button.set_sensitive(
                    state
                        .list()
                        .get(menu.selected() as usize)
                        .is_some_and(|item| item.name.is_some()),
                );
            }
        };
        update(&menu);
        menu.connect_selected_notify(update);
        for (button, empty) in [(&rename, false), (&clear, true)] {
            let name = name.downgrade();
            let menu = menu.downgrade();
            let state = session.clone();
            let view = self.clone();
            button.connect_clicked(move |_| {
                let (Some(menu), Some(field)) = (menu.upgrade(), name.upgrade()) else {
                    return;
                };
                let Some(item) = state.list().get(menu.selected() as usize) else {
                    return;
                };
                let new = (!empty).then(|| field.text().to_string());
                view.review_name(state.change(item.id, new));
            });
        }
        undo.set_sensitive(session.undo().is_some());
        let view = self.clone();
        undo.connect_clicked(move |_| view.review_name(session.undo().ok_or(Issue::Changed)));
    }

    fn review_name(self: &Rc<Self>, change: Result<Change, Issue>) {
        let l = self.loc;
        let Some(ticket) = self.begin() else {
            return;
        };
        let change = match change {
            Ok(change) => change,
            Err(issue) => {
                self.set_busy(false);
                self.message(copy::session_error(l, issue), true);
                return;
            }
        };
        let Some(dialog) = copy::live(l, &change) else {
            self.set_busy(false);
            return;
        };
        self.confirm(ticket, dialog, move |view| {
            let selected = change.target().map(|w| w.id);
            let done = view.clone();
            view.coord
                .spawn_scoped(&view.rt, change.apply(), move |result| {
                    if done.current(ticket) {
                        done.set_busy(false);
                        done.display_session_result(selected, result);
                    }
                });
        });
    }

    fn display_session_result(
        self: &Rc<Self>,
        selected: Option<u64>,
        result: Result<ResultView, Issue>,
    ) {
        let l = self.loc;
        match result {
            Ok(outcome) => {
                self.show_session(Some(outcome.session), selected);
                let text = if outcome.disappeared {
                    tr(
                        l,
                        "原工作区已不在列表中，无法撤销。",
                        "The original workspace is no longer listed. Undo is unavailable.",
                    )
                } else if !outcome.acknowledged {
                    tr(
                        l,
                        "未收到操作回执，重新读取后已核实名称。",
                        "No acknowledgement arrived. The new name was verified by reading it back.",
                    )
                } else {
                    tr(
                        l,
                        "已核对当前会话的工作区名称，未修改文件。",
                        "Workspace name verified for this session. No files changed.",
                    )
                };
                self.message(text, false);
            }
            Err(issue) => {
                self.message(copy::session_error(l, issue), true);
                if matches!(
                    issue,
                    Issue::Unavailable | Issue::Changed | Issue::Unverified
                ) {
                    self.live.borrow_mut().take();
                    if let Some(host) = self.transient.upgrade() {
                        clear_box_children(&host);
                        host.append(&caption(tr(
                            l,
                            "请刷新后重新选择工作区。",
                            "Refresh to select a workspace again.",
                        )));
                    }
                }
            }
        }
    }
}
