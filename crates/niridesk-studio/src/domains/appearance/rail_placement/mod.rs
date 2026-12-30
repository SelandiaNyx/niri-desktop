//! Studio layout card for the optical rail. Bind only while mapped, keep
//! one outstanding load or write, and coalesce output changes behind it.
//! Hotplug never writes a preference. The widget owns this controller and
//! every back-reference to a widget is weak.

mod choices;
mod session;
#[cfg(test)]
mod mapped_tests;

use crate::domains::{
    DomainCoordinator, build_list, build_list_row, build_section_card, set_pointer,
    widgets_kit::build_compact_dropdown,
};
use crate::runtime::StudioRuntime;
use gtk4::{gio, glib, prelude::*};
use niridesk_design::tr;
use niridesk_ipc::{UiLocale, protocol::RailPlacementStatus as Status};
use niridesk_sys::RailPlacement as Choice;
use session::{Action, Problem, View};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

/// GDK's display list outlives the window. Disconnect before remapping and
/// on final destruction, including the case where unmap never arrives.
struct Watch(gio::ListModel, Option<glib::SignalHandlerId>);

impl Drop for Watch {
    fn drop(&mut self) {
        if let Some(id) = self.1.take() {
            self.0.disconnect(id);
        }
    }
}

struct Editor {
    runtime: StudioRuntime,
    coord: DomainCoordinator,
    loc: UiLocale,
    picker: glib::WeakRef<gtk4::DropDown>,
    retry: glib::WeakRef<gtk4::Button>,
    undo: glib::WeakRef<gtk4::Button>,
    refresh: glib::WeakRef<gtk4::Button>,
    status: glib::WeakRef<gtk4::Label>,
    watch: RefCell<Option<Watch>>,
    busy: Cell<bool>,
    refresh_again: Cell<bool>,
    serial: Cell<u64>,
    options: RefCell<Vec<Choice>>,
    view: RefCell<Option<View>>,
}

impl Editor {
    fn watch(self: &Rc<Self>) {
        let Some(picker) = self.picker.upgrade() else {
            return;
        };
        let list = choices::monitors(&picker);
        let weak = Rc::downgrade(self);
        let id = list.connect_items_changed(move |_, _, _, _| {
            if let Some(editor) = weak.upgrade() {
                editor.request(Action::Read);
            }
        });
        self.watch.replace(Some(Watch(list, Some(id))));
        self.request(Action::Read);
    }

    fn set_controls(&self, ready: bool) {
        let data = self.view.borrow();
        if let Some(picker) = self.picker.upgrade() {
            picker.set_sensitive(ready && data.is_some());
        }
        if let Some(btn) = self.refresh.upgrade() {
            btn.set_sensitive(ready);
        }
        if let Some(btn) = self.undo.upgrade() {
            btn.set_sensitive(
                ready
                    && data
                        .as_ref()
                        .is_some_and(|v| v.document.undo_preview().is_some()),
            );
        }
        if let Some(btn) = self.retry.upgrade() {
            btn.set_visible(data.as_ref().is_some_and(|v| {
                matches!(
                    v.status,
                    Status::NotLoaded | Status::Unconfirmed | Status::Inactive
                )
            }));
            btn.set_sensitive(ready);
        }
    }

    fn request(self: &Rc<Self>, action: Action) {
        if self.runtime.gallery || self.runtime.read_only_mode || self.watch.borrow().is_none() {
            return;
        }
        if self.busy.replace(true) {
            if matches!(action, Action::Read) {
                self.refresh_again.set(true);
            }
            return;
        }
        self.set_controls(false);
        if let Some(status) = self.status.upgrade() {
            status.set_text(if matches!(action, Action::Read) {
                tr(self.loc, "正在检查侧栏位置…", "Checking rail placement…")
            } else {
                tr(self.loc, "正在应用设置…", "Applying settings…")
            });
        }
        let prior = self.view.borrow().as_ref().map(|v| v.document.clone());
        let work = session::run(self.runtime.socket_path.clone(), prior, action);
        let id = self.serial.get().wrapping_add(1);
        self.serial.set(id);
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(&self.runtime, work, move |result| {
            let Some(editor) = weak.upgrade() else { return };
            if editor.serial.get() == id {
                editor.complete(result);
            }
        });
    }

    fn complete(self: &Rc<Self>, result: Result<View, Problem>) {
        let Some(picker) = self.picker.upgrade() else {
            return;
        };
        let loc = self.loc;
        // Model replacement emits selected-notify synchronously. Leave busy
        // set through both operations, and also compare values in the handler.
        let text = match result {
            Ok(data) => {
                let out = choices::options(loc, data.document.value(), choices::available(&picker));
                let refs: Vec<_> = out.labels.iter().map(String::as_str).collect();
                self.options.replace(out.choices);
                picker.set_model(Some(&gtk4::StringList::new(&refs)));
                picker.set_selected(out.selected);
                let text = session::message(loc, data.status, out.offline);
                self.view.replace(Some(data));
                text
            }
            Err(problem) => {
                self.view.take();
                self.options.borrow_mut().clear();
                picker.set_model(Some(&gtk4::StringList::new(&[tr(
                    loc,
                    "请刷新",
                    "Refresh",
                )])));
                match problem {
                    Problem::Changed => session::message(loc, Status::Changed, false),
                    Problem::Read => tr(
                        loc,
                        "无法读取侧栏位置，原设置已保留。",
                        "Could not read rail placement. Existing settings were left intact.",
                    ),
                    Problem::Write => tr(
                        loc,
                        "未能确认保存结果，请刷新后再试。",
                        "Could not confirm the save. Refresh before trying again.",
                    ),
                }
            }
        };
        if let Some(status) = self.status.upgrade() {
            status.set_text(text);
        }
        self.busy.set(false);
        self.set_controls(true);
        if self.refresh_again.replace(false) {
            self.request(Action::Read);
        }
    }

    fn select(self: &Rc<Self>, index: u32) {
        if self.busy.get() {
            return;
        }
        let Some(next) = self.options.borrow().get(index as usize).cloned() else {
            return;
        };
        if self
            .view
            .borrow()
            .as_ref()
            .is_some_and(|v| v.document.value() != &next)
        {
            self.request(Action::Select(next));
        }
    }
}

pub(super) fn build(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "侧栏显示位置", "Rail placement"),
        Some(tr(
            loc,
            "选择侧栏所在的屏幕。固定屏幕断开时，侧栏会临时移到可用屏幕。",
            "Choose where the rail appears. If a pinned display disconnects, the rail temporarily moves to another display.",
        )),
    );
    let refresh = gtk4::Button::with_label(tr(loc, "刷新", "Refresh"));
    let undo = gtk4::Button::with_label(tr(loc, "撤销", "Undo"));
    let retry = gtk4::Button::with_label(tr(loc, "重新应用", "Reapply"));
    for b in [&refresh, &undo, &retry] {
        set_pointer(b);
        b.add_css_class("nd-action-secondary");
        b.set_sensitive(false);
    }
    actions.append(&refresh);
    actions.append(&undo);
    let list = build_list();
    let row = build_list_row(None, tr(loc, "目标屏幕", "Display"), None, false);
    let picker = build_compact_dropdown(&[tr(loc, "默认屏幕", "Default display").to_owned()], 24);
    picker.add_css_class("nd-user-content");
    picker.set_sensitive(false);
    row.trailing.append(&picker);
    list.append(&row.root);
    body.append(&list);
    let line = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let status = gtk4::Label::new(None);
    status.add_css_class("nd-caption");
    status.set_xalign(0.0);
    status.set_hexpand(true);
    status.set_wrap(true);
    status.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    line.append(&status);
    line.append(&retry);
    retry.set_visible(false);
    body.append(&line);

    if runtime.read_only_mode || runtime.gallery {
        status.set_text(tr(loc, "只读预览", "Read-only preview"));
        return card;
    }

    let editor = Rc::new(Editor {
        runtime: runtime.clone(),
        coord: coord.clone(),
        loc,
        picker: picker.downgrade(),
        retry: retry.downgrade(),
        undo: undo.downgrade(),
        refresh: refresh.downgrade(),
        status: status.downgrade(),
        watch: RefCell::default(),
        busy: Cell::new(false),
        refresh_again: Cell::new(false),
        serial: Cell::new(0),
        options: RefCell::default(),
        view: RefCell::default(),
    });
    for (button, action) in [
        (refresh, Action::Read),
        (undo, Action::Undo),
        (retry, Action::Retry),
    ] {
        let weak = Rc::downgrade(&editor);
        button.connect_clicked(move |_| {
            if let Some(editor) = weak.upgrade() {
                editor.request(action.clone());
            }
        });
    }
    let weak = Rc::downgrade(&editor);
    picker.connect_selected_notify(move |picker| {
        if let Some(editor) = weak.upgrade() {
            editor.select(picker.selected());
        }
    });
    let weak = Rc::downgrade(&editor);
    card.connect_unmap(move |_| {
        if let Some(editor) = weak.upgrade() {
            editor.watch.take();
            editor.refresh_again.set(false);
        }
    });
    card.connect_map(move |_| editor.watch());
    card
}
