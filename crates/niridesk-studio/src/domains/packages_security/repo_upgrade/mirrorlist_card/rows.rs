//! A bounded page of native controls. Rows use the draft's immutable
//! positions and a per-render ticket, never an address lookup. The backend
//! rejects out-of-group moves, changes to HTTP and disabling the last HTTPS.

use gtk4::{glib, prelude::*};
use niridesk_design::tr;
use niridesk_sys::{MIRROR_PAGE_SIZE, MirrorProbeStatus, MirrorWorkspace};
use std::rc::Rc;

use super::super::mirrorlist_helpers::{format_mirror_enabled_badge, format_mirror_rtt_badge};
use super::{
    View,
    helpers::{caption, explanation},
};
use crate::domains::{
    BadgeKind, build_list, clear_box_children, configure_ellipsize, make_pill_button,
    set_badge_state, set_pointer,
};

impl View {
    pub(super) fn editable(&self, ticket: u64) -> bool {
        self.gate.current(ticket)
            && !self.panel.is_visible()
            && !self.rt.read_only_mode
            && self
                .draft
                .borrow()
                .as_ref()
                .is_some_and(|ws| ws.issue().is_none())
    }

    pub(super) fn render(self: &Rc<Self>) {
        let ticket = self.gate.advance();
        let loc = self.loc;
        let state = self.draft.borrow();
        clear_box_children(&self.content);
        let Some(ws) = state.as_ref() else {
            set_badge_state(&self.count, BadgeKind::Warn, tr(loc, "未知", "Unknown"));
            return;
        };
        let rows = ws.entries();
        let writable = !self.rt.read_only_mode && ws.issue().is_none();
        if let Some(issue) = ws.issue() {
            set_badge_state(
                &self.count,
                BadgeKind::Warn,
                tr(loc, "仅供查看", "Preview only"),
            );
            self.content.append(&caption(explanation(issue, loc)));
        } else {
            let (label, kind) = format_mirror_enabled_badge(
                rows.iter().filter(|e| e.enabled).count(),
                rows.len(),
                loc,
            );
            set_badge_state(
                &self.count,
                if ws.dirty() { BadgeKind::Warn } else { kind },
                &label,
            );
            let summary = format!(
                "{} {}",
                tr(loc, "直接引用该列表的仓库", "Repositories using this list"),
                ws.repositories().join(" · ")
            );
            let repos = caption(&summary);
            repos.add_css_class("nd-user-content");
            self.content.append(&repos);
            if self.rt.read_only_mode {
                self.content.append(&caption(tr(
                    loc,
                    "只读预览，不联网或修改文件。",
                    "Read-only preview. No network access or file changes.",
                )));
            }
        }
        if rows.iter().any(|e| !e.url.starts_with("https://")) {
            self.content.append(&caption(tr(
                loc,
                "列表含未加密镜像。它们的启用状态和位置保持不变，也不会参与检查。",
                "HTTP mirrors keep their current state and position. They are never checked.",
            )));
        }
        if rows.is_empty() {
            return;
        }
        let pages = rows.len().div_ceil(MIRROR_PAGE_SIZE);
        let page = self.page.get().min(pages - 1);
        self.page.set(page);
        let start = page * MIRROR_PAGE_SIZE;
        let end = (start + MIRROR_PAGE_SIZE).min(rows.len());
        if writable {
            self.presets(ticket);
            let buttons = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            let bench = make_pill_button(tr(loc, "检查本页", "Check page"), false);
            let sort =
                make_pill_button(tr(loc, "优先响应快的镜像", "Prefer faster mirrors"), false);
            let save = make_pill_button(tr(loc, "审阅更改", "Review edits"), true);
            let undo = make_pill_button(tr(loc, "审阅撤销", "Review undo"), false);
            bench.set_sensitive(
                !ws.dirty()
                    && rows[start..end]
                        .iter()
                        .any(|r| r.enabled && r.url.starts_with("https://")),
            );
            sort.set_sensitive(
                rows.iter()
                    .any(|r| r.enabled && r.probe_status == MirrorProbeStatus::Reachable),
            );
            save.set_sensitive(ws.dirty());
            undo.set_sensitive(ws.can_undo());
            let weak = Rc::downgrade(self);
            bench.connect_clicked(move |button| {
                if let Some(view) = weak.upgrade().filter(|v| v.editable(ticket)) {
                    view.request_check(button)
                }
            });
            let weak = Rc::downgrade(self);
            sort.connect_clicked(move |_| {
                if let Some(view) = weak.upgrade().filter(|v| v.editable(ticket)) {
                    if view
                        .draft
                        .borrow_mut()
                        .as_mut()
                        .is_some_and(MirrorWorkspace::sort_tested)
                    {
                        view.message.set_text(tr(
                            loc,
                            "已在各连续段内优先排列响应较快的镜像。",
                            "Faster mirrors moved up within each group.",
                        ));
                        view.queue_redraw();
                    } else {
                        view.message.set_text(tr(
                            loc,
                            "当前顺序无需调整。",
                            "The current order needs no changes.",
                        ));
                    }
                }
            });
            for (button, inverse) in [(&save, false), (&undo, true)] {
                let weak = Rc::downgrade(self);
                button.connect_clicked(move |_| {
                    if let Some(view) = weak.upgrade().filter(|v| v.editable(ticket)) {
                        view.review(inverse)
                    }
                });
            }
            for button in [&bench, &sort, &save, &undo] {
                buttons.append(button)
            }
            self.content.append(&buttons);
            self.content.append(&caption(if ws.dirty(){
                tr(loc,"更改尚未保存。检查仅适用于已保存的镜像。","Unsaved changes. Only saved mirrors can be checked.")
            }else{
                tr(loc,"保留至少一个已启用的加密镜像。注释、空行与未加密镜像将列表分段。",
                    "Keep at least one HTTPS mirror active. Comments, blank lines and HTTP mirrors separate groups.")
            }));
        }
        if pages > 1 {
            let nav = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            let label = caption(&format!("{} / {pages}", page + 1));
            label.set_xalign(0.5);
            nav.append(&label);
            for (title, to) in [
                (tr(loc, "上一页", "Previous"), page.checked_sub(1)),
                (
                    tr(loc, "下一页", "Next"),
                    (page + 1 < pages).then_some(page + 1),
                ),
            ] {
                let button = make_pill_button(title, false);
                button.set_sensitive(to.is_some());
                let weak = Rc::downgrade(self);
                button.connect_clicked(move |_| {
                    if let Some(view) = weak
                        .upgrade()
                        .filter(|v| v.gate.current(ticket) && !v.panel.is_visible())
                        && let Some(to) = to
                    {
                        view.page.set(to);
                        view.queue_redraw();
                    }
                });
                nav.append(&button);
            }
            self.content.append(&nav);
        }
        let list = build_list();
        for pos in start..end {
            list.append(&self.row(ws, ticket, pos, writable));
        }
        let scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .min_content_height(170)
            .max_content_height(360)
            .propagate_natural_height(true)
            .hexpand(true)
            .child(&list)
            .build();
        self.content.append(&scroll);
    }

    fn row(
        self: &Rc<Self>,
        ws: &MirrorWorkspace,
        ticket: u64,
        pos: usize,
        writable: bool,
    ) -> gtk4::Box {
        let loc = self.loc;
        let entry = &ws.entries()[pos];
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        row.add_css_class("nd-row");
        row.add_css_class("compact");
        let toggle = gtk4::Switch::builder()
            .active(entry.enabled)
            .valign(gtk4::Align::Center)
            .build();
        let label = format!(
            "{} {} · {}",
            tr(loc, "切换镜像", "Toggle mirror"),
            pos + 1,
            entry.url
        );
        toggle.update_property(&[gtk4::accessible::Property::Label(&label)]);
        set_pointer(&toggle);
        toggle.set_sensitive(writable && ws.can_toggle(pos));
        let weak = Rc::downgrade(self);
        toggle.connect_state_set(move |_, state| {
            if let Some(view) = weak.upgrade().filter(|v| v.editable(ticket))
                && view.draft.borrow_mut().as_mut().is_some_and(|ws| {
                    ws.entries().get(pos).is_some_and(|e| e.enabled != state) && ws.toggle(pos)
                })
            {
                view.message.set_text("");
                view.queue_redraw();
            }
            glib::Propagation::Stop
        });
        row.append(&toggle);
        let address = gtk4::Label::new(Some(&entry.url));
        address.add_css_class("nd-row-title");
        address.add_css_class("nd-user-content");
        address.set_tooltip_text(Some(&entry.url));
        address.set_hexpand(true);
        address.set_xalign(0.0);
        configure_ellipsize(&address, 52);
        row.append(&address);
        let badge = gtk4::Label::new(None);
        badge.add_css_class("nd-tabular");
        let (text, kind) = if entry.url.starts_with("http://") {
            (tr(loc, "未加密", "HTTP").to_owned(), BadgeKind::Warn)
        } else {
            format_mirror_rtt_badge(entry, loc)
        };
        set_badge_state(&badge, kind, &text);
        row.append(&badge);
        for (symbol, hint, to) in [
            ("↑", tr(loc, "上移", "Move up"), pos.saturating_sub(1)),
            ("↓", tr(loc, "下移", "Move down"), pos + 1),
        ] {
            let button = make_pill_button(symbol, false);
            button.set_tooltip_text(Some(hint));
            let label = format!("{hint} · {}", entry.url);
            button.update_property(&[gtk4::accessible::Property::Label(&label)]);
            button.set_sensitive(writable && ws.can_swap(pos, to));
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(view) = weak.upgrade().filter(|v| v.editable(ticket))
                    && view
                        .draft
                        .borrow_mut()
                        .as_mut()
                        .is_some_and(|ws| ws.swap(pos, to))
                {
                    view.page.set(to / MIRROR_PAGE_SIZE);
                    view.message.set_text("");
                    view.queue_redraw();
                }
            });
            row.append(&button)
        }
        row
    }
}
