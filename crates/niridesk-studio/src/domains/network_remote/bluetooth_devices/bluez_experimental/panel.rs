//! Separate from adapter power and battery reporting. Mapping, syncing or
//! refreshing the device list never inspects the file or service. After
//! user consent, the reviewed opaque document is checked again on a worker.

use super::{PATH, Problem, Review, State, copy};
use crate::domains::{
    DomainCoordinator, build_list, build_list_row, confirm_destructive, make_pill_button,
};
use crate::runtime::StudioRuntime;
use gtk4::{glib, prelude::*};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::ConfigFilesManager;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

pub(in super::super) fn build(
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    assemble(rt, coord, loc).0
}

fn label() -> gtk4::Label {
    let text = gtk4::Label::new(None);
    text.set_xalign(0.0);
    text.set_wrap(true);
    text.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    text.add_css_class("nd-caption");
    text
}

fn assemble(
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> (gtk4::Box, Rc<Panel>) {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let list = build_list();
    let row = build_list_row(
        Some("preferences-system-symbolic"),
        tr(loc, "蓝牙实验接口", "Experimental Bluetooth interfaces"),
        Some(tr(
            loc,
            "全局设置。查看时不会启动蓝牙服务。",
            "Global preference. Checking does not start Bluetooth.",
        )),
        false,
    );
    let check = make_pill_button(tr(loc, "查看设置", "Review setting"), false);
    row.trailing.append(&check);
    list.append(&row.root);
    root.append(&list);
    let feedback = label();
    let details = gtk4::Expander::new(Some(tr(loc, "查看配置字段", "View configuration field")));
    let fields = label();
    fields.set_selectable(true);
    fields.add_css_class("nd-user-content");
    fields.add_css_class("monospace");
    details.set_child(Some(&fields));
    let buttons = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let change = make_pill_button("", false);
    let undo = make_pill_button(tr(loc, "撤销上次更改", "Undo last change"), false);
    buttons.append(&change);
    buttons.append(&undo);
    root.append(&feedback);
    root.append(&details);
    root.append(&buttons);

    let panel = Rc::new(Panel {
        rt: rt.clone(),
        coord: coord.clone(),
        loc,
        check: check.downgrade(),
        feedback,
        details,
        fields,
        buttons,
        change,
        undo,
        generation: Cell::new(0),
        busy: Cell::new(false),
        review: RefCell::new(None),
    });
    panel.clear();
    // The review button alone owns the controller. The back-reference is
    // weak, as are every other widget callback and asynchronous completion.
    let owner = panel.clone();
    check.connect_clicked(move |_| owner.start(None));
    for (button, reverting) in [(&panel.change, false), (&panel.undo, true)] {
        let weak = Rc::downgrade(&panel);
        button.connect_clicked(move |button| {
            if let Some(panel) = weak.upgrade() {
                panel.confirm(button, reverting);
            }
        });
    }
    let weak = Rc::downgrade(&panel);
    root.connect_unmap(move |_| {
        if let Some(panel) = weak.upgrade() {
            panel.clear();
        }
    });
    (root, panel)
}

struct Panel {
    rt: StudioRuntime,
    coord: DomainCoordinator,
    loc: UiLocale,
    check: glib::WeakRef<gtk4::Button>,
    feedback: gtk4::Label,
    details: gtk4::Expander,
    fields: gtk4::Label,
    buttons: gtk4::Box,
    change: gtk4::Button,
    undo: gtk4::Button,
    generation: Cell<u64>,
    busy: Cell<bool>,
    review: RefCell<Option<Review>>,
}

impl Panel {
    fn revoke(&self) -> u64 {
        let id = self.generation.get().wrapping_add(1);
        self.generation.set(id);
        id
    }

    fn clear(&self) {
        self.revoke();
        self.review.replace(None);
        self.buttons.set_visible(false);
        self.details.set_expanded(false);
        self.details.set_visible(false);
        self.fields.set_text("");
        self.feedback.set_visible(false);
        self.feedback.set_text("");
    }

    fn tell(&self, text: &str) {
        self.feedback.set_text(text);
        self.feedback.set_visible(true);
    }

    fn present(&self, result: Result<Review, Problem>, applied: Option<bool>) {
        self.clear();
        let loc = self.loc;
        let review = match result {
            Ok(value) => value,
            Err(issue) => {
                self.tell(copy::failure(loc, issue));
                return;
            }
        };
        let outcome = match applied {
            Some(false) => tr(loc, "已保存并核实文件。", "File saved and verified. "),
            Some(true) => tr(loc, "已撤销并核实文件。", "Undo verified in the file. "),
            None => "",
        };
        let trusted = review.state() != State::Unverified;
        let editable = trusted && !self.rt.read_only_mode;
        let mut summary = format!(
            "{}{}   {}\n{}",
            outcome,
            tr(loc, "文件设置", "File setting"),
            copy::value(loc, review.current()),
            copy::state(loc, review.state())
        );
        if trusted {
            summary.push('\n');
            summary.push_str(if editable {
                copy::risk(loc)
            } else {
                tr(
                    loc,
                    "只读模式下无法修改。",
                    "Editing is unavailable in read-only mode.",
                )
            });
        }
        self.tell(&summary);
        let mut text = format!("{}\n{}", PATH, review.line());
        if editable {
            for (undo, caption) in [
                (false, tr(loc, "更改后", "After change")),
                (true, tr(loc, "撤销后", "After undo")),
            ] {
                if let Some(field) = review.change(undo) {
                    text.push_str(&format!("\n\n{caption}\n{field}"));
                }
            }
        }
        self.fields.set_text(&text);
        self.details.set_visible(true);
        if editable {
            self.change
                .set_label(copy::action(loc, false, review.next()));
            self.undo.set_visible(review.undo().is_some());
            self.review.replace(Some(review));
            self.buttons.set_visible(true);
        }
    }

    fn start(self: &Rc<Self>, approved: Option<(Review, bool)>) {
        let Some(button) = self.check.upgrade().filter(|b| b.is_mapped()) else {
            return;
        };
        if self.busy.get() || (self.rt.read_only_mode && approved.is_some()) {
            return;
        }
        self.busy.set(true);
        self.clear();
        button.set_sensitive(false);
        let id = self.generation.get();
        let applied = approved.as_ref().map(|(_, undo)| *undo);
        self.tell(if applied.is_some() {
            tr(
                self.loc,
                "正在核对配置并等待授权…",
                "Checking the file and waiting for authorization…",
            )
        } else {
            tr(
                self.loc,
                "正在核对服务和配置…",
                "Checking the service and configuration…",
            )
        });
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(
            &self.rt,
            async move {
                let files = ConfigFilesManager::from_default_paths();
                if let Some((review, undo)) = approved {
                    files.apply_bluez_experimental(&review, undo).await
                } else {
                    files.review_bluez_experimental().await
                }
            },
            move |result| {
                let Some(panel) = weak.upgrade() else { return };
                panel.busy.set(false);
                if let Some(check) = panel.check.upgrade() {
                    check.set_sensitive(true);
                    if panel.generation.get() == id && check.is_mapped() {
                        panel.present(result, applied);
                    }
                }
            },
        );
    }

    fn confirm(self: &Rc<Self>, button: &gtk4::Button, undo: bool) {
        if self.rt.read_only_mode || self.busy.get() || !button.is_mapped() {
            return;
        }
        let Some(review) = self.review.borrow().clone() else {
            return;
        };
        let next = if undo {
            let Some(saved) = review.undo() else { return };
            saved
        } else {
            review.next()
        };
        let label = copy::action(self.loc, undo, next);
        let body = copy::confirm(self.loc, review.current(), next, review.state());
        let generation = self.coord.generation();
        let id = self.revoke();
        let weak = Rc::downgrade(self);
        confirm_destructive(Some(button), label, &body, label, move || {
            if let Some(panel) = weak
                .upgrade()
                .filter(|v| v.generation.get() == id && v.coord.generation() == generation)
            {
                panel.start(Some((review, undo)));
            }
        });
    }
}

#[cfg(test)]
mod tests;
