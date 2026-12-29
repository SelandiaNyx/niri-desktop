//! Explicit discovery and review for two independent system documents.
//! Database and resource checks run off the GTK thread. Unmapping retires
//! open confirmations while a submitted operation is never retried.
//! Weak widget handles keep view rebuilds from retaining the old card.

mod copy;
mod rows;
#[cfg(test)]
mod tests;

use super::inspection_ticket;
use crate::{
    domains::{
        DomainCoordinator, build_disclosure, clear_box_children, config_write_error_text,
        confirm_action, make_pill_button,
    },
    runtime::StudioRuntime,
};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::system_ops::config_manager::regional::{Change, Field, Issue, Review};
use std::{cell::Cell, rc::Rc};

struct Panel {
    rt: StudioRuntime,
    coord: DomainCoordinator,
    loc: UiLocale,
    primary: Field,
    version: Cell<u64>,
    busy: Cell<bool>,
    check: glib::WeakRef<gtk4::Button>,
    status: glib::WeakRef<gtk4::Label>,
    rows: glib::WeakRef<gtk4::Box>,
}

fn label(text: &str) -> gtk4::Label {
    let caption = gtk4::Label::new(Some(text));
    caption.add_css_class("nd-caption");
    caption.set_hexpand(true);
    caption.set_xalign(0.0);
    caption.set_wrap(true);
    caption.set_wrap_mode(pango::WrapMode::WordChar);
    caption.set_max_width_chars(1);
    caption
}

impl Panel {
    fn invalidate(&self) {
        self.version.set(self.version.get().saturating_add(1));
    }
    fn message(&self, text: &str) {
        if let Some(label) = self.status.upgrade() {
            label.set_text(text);
            label.set_visible(!text.is_empty());
        }
    }
    fn begin(&self, ticket: u64, opening: u64) -> Option<u64> {
        if self.busy.get() || !self.check.upgrade()?.is_mapped() {
            return None;
        }
        let token = inspection_ticket(
            self.rt.read_only_mode,
            opening,
            self.coord.generation(),
            ticket,
            &self.version,
        )?;
        self.busy.set(true);
        if let Some(button) = self.check.upgrade() {
            button.set_sensitive(false);
        }
        if let Some(rows) = self.rows.upgrade() {
            rows.set_sensitive(false);
        }
        Some(token)
    }
    fn finish(&self, token: u64) -> bool {
        self.busy.set(false);
        if let Some(button) = self.check.upgrade() {
            button.set_sensitive(!self.rt.read_only_mode);
        }
        let Some(rows) = self.rows.upgrade() else {
            return false;
        };
        rows.set_sensitive(true);
        clear_box_children(&rows);
        if token != self.version.get() || !rows.is_mapped() {
            self.message(tr(
                self.loc,
                "请重新检查当前设置。",
                "Check the current settings again.",
            ));
            return false;
        }
        true
    }
    fn inspect(self: &Rc<Self>) {
        let Some(token) = self.begin(self.version.get(), self.coord.generation()) else {
            return;
        };
        self.message(tr(
            self.loc,
            "正在核对本机可用选项…",
            "Checking installed choices…",
        ));
        let manager = self.rt.config_mgr.clone();
        let key = self.primary;
        let panel = self.clone();
        self.coord.spawn_scoped(
            &self.rt,
            async move {
                tokio::task::spawn_blocking(move || manager.review_regional(key))
                    .await
                    .unwrap_or(Err(Issue::Unavailable))
            },
            move |result| {
                if !panel.finish(token) {
                    return;
                }
                match result {
                    Ok(review) => {
                        panel.message("");
                        panel.populate(&review);
                    }
                    Err(issue) => panel.message(copy::reason(panel.loc, issue)),
                }
            },
        );
    }

    fn confirm(self: &Rc<Self>, button: &gtk4::Button, change: Change) {
        if self.busy.get()
            || self.rt.read_only_mode
            || !button.is_mapped()
            || !button.is_sensitive()
        {
            return;
        }
        let opening = self.coord.generation();
        let ticket = self.version.get();
        let caption = if change.undo() {
            tr(self.loc, "撤销更改", "Undo change")
        } else {
            tr(self.loc, "授权并保存", "Authorize and save")
        };
        let parent = button.downgrade();
        let panel = self.clone();
        confirm_action(
            Some(button),
            copy::title(self.loc, change.field()),
            &copy::body(self.loc, &change),
            caption,
            move || {
                if !parent
                    .upgrade()
                    .is_some_and(|b| b.is_mapped() && b.is_sensitive())
                {
                    return;
                }
                let Some(token) = panel.begin(ticket, opening) else {
                    return;
                };
                panel.submit(change, token);
            },
        );
    }

    fn submit(self: &Rc<Self>, change: Change, token: u64) {
        self.message(tr(
            self.loc,
            "正在核对设置并等待授权…",
            "Checking settings and waiting for authorization…",
        ));
        let manager = self.rt.config_mgr.clone();
        let panel = self.clone();
        let undo = change.undo();
        self.coord.spawn_scoped(
            &self.rt,
            async move { manager.apply_regional(change).await },
            move |result| {
                if !panel.finish(token) {
                    return;
                }
                match result {
                    Ok(review) => {
                        panel.populate(&review);
                        panel.message(if undo {
                            tr(
                                panel.loc,
                                "已核实文件恢复结果，当前会话不变。",
                                "File restoration verified. The current session stays unchanged.",
                            )
                        } else {
                            tr(
                                panel.loc,
                                "已核实保存结果，当前会话不变。",
                                "Saved file verified. The current session stays unchanged.",
                            )
                        });
                    }
                    Err(error) => panel.message(config_write_error_text(panel.loc, &error)),
                }
            },
        );
    }
}

fn append_panel(
    parent: &gtk4::Box,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
    primary: Field,
) {
    let title = if primary == Field::Language {
        tr(loc, "检查系统语言", "Check system language")
    } else {
        tr(loc, "检查控制台设置", "Check console settings")
    };
    let check = make_pill_button(title, false);
    check.set_sensitive(!runtime.read_only_mode);
    check.set_halign(gtk4::Align::Start);
    let status = label("");
    status.set_visible(false);
    let rows = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    parent.append(&check);
    parent.append(&status);
    parent.append(&rows);
    let panel = Rc::new(Panel {
        rt: runtime.clone(),
        coord: coord.clone(),
        loc,
        primary,
        version: Cell::new(1),
        busy: Cell::new(false),
        check: check.downgrade(),
        rows: rows.downgrade(),
        status: status.downgrade(),
    });
    let controller = panel.clone();
    check.connect_clicked(move |_| controller.inspect());
    parent.connect_unmap(move |_| {
        panel.invalidate();
        if !panel.busy.get() {
            if let Some(rows) = panel.rows.upgrade() {
                clear_box_children(&rows);
            }
            panel.message("");
        }
    });
}

pub(super) fn build_locale_section(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let body = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    body.set_margin_top(6);
    body.append(&label(if runtime.read_only_mode {
        tr(loc,"只读预览，未检查本机设置。","Read-only preview. Local settings have not been checked.")
    }else{
        tr(loc,"分别检查可用选项。每次只改一项，原文和撤销记录与配置编辑器共享。",
            "Check installed choices separately. Each review changes one setting. The file and undo history are shared with the configuration editor.")
    }));
    append_panel(&body, runtime, coord, loc, Field::Language);
    append_panel(&body, runtime, coord, loc, Field::Keymap);
    build_disclosure(
        tr(
            loc,
            "系统语言与文本控制台",
            "System language and text console",
        ),
        None,
        false,
        &body,
    )
}
