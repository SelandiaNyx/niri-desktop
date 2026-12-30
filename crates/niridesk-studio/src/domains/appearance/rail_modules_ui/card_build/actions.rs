//! Bind one mapped editor to the last confirmed rail-layout.json snapshot.
//! A single outstanding job owns the switches and undo. Widgets are weak,
//! row rebuilds cannot call into a retired editor, and a stale or unreadable
//! snapshot never silently becomes a writable set of defaults.

use gtk4::{glib, prelude::*};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{RailLayoutConfig, RailLayoutDocument as Document};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use super::super::helpers::WeakFnSlot;
use super::layout::RailCardWidgets;
use super::session::{self, Action, Error, Status};
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

pub(super) type PersistCfgFn = Rc<dyn Fn(RailLayoutConfig, &'static str)>;

pub(super) struct Editor {
    rt: StudioRuntime,
    coord: DomainCoordinator,
    loc: UiLocale,
    state: Rc<RefCell<RailLayoutConfig>>,
    redraw: WeakFnSlot,
    document: RefCell<Option<Document>>,
    busy: Cell<bool>,
    refresh_again: Cell<bool>,
    serial: Cell<u64>,
    card: glib::WeakRef<gtk4::Box>,
    edits: glib::WeakRef<gtk4::Box>,
    status: glib::WeakRef<gtk4::Label>,
    refresh: glib::WeakRef<gtk4::Button>,
    retry: glib::WeakRef<gtk4::Button>,
    reset: glib::WeakRef<gtk4::Button>,
    undo: glib::WeakRef<gtk4::Button>,
    label: glib::WeakRef<gtk4::Entry>,
    target: glib::WeakRef<gtk4::Entry>,
}

impl Editor {
    pub(super) fn new(
        rt: &StudioRuntime,
        coord: &DomainCoordinator,
        w: &RailCardWidgets,
        state: Rc<RefCell<RailLayoutConfig>>,
        redraw: WeakFnSlot,
        loc: UiLocale,
    ) -> Rc<Self> {
        Rc::new(Self {
            rt: rt.clone(),
            coord: coord.clone(),
            loc,
            state,
            redraw,
            document: RefCell::new(None),
            busy: Cell::new(false),
            refresh_again: Cell::new(false),
            serial: Cell::new(0),
            card: w.card.downgrade(),
            edits: w.edits.downgrade(),
            status: w.status_lbl.downgrade(),
            refresh: w.refresh.downgrade(),
            retry: w.retry.downgrade(),
            reset: w.defaults_btn.downgrade(),
            undo: w.restore_btn.downgrade(),
            label: w.label_entry.downgrade(),
            target: w.target_entry.downgrade(),
        })
    }

    pub(super) fn persist(self: &Rc<Self>) -> PersistCfgFn {
        let weak = Rc::downgrade(self);
        Rc::new(move |next, msg| {
            if let Some(editor) = weak.upgrade() {
                editor.request(Action::Set(next), msg);
            }
        })
    }

    fn mapped(&self) -> bool {
        self.card.upgrade().is_some_and(|w| w.is_mapped())
    }

    fn enabled(&self, ready: bool) {
        let doc = self.document.borrow();
        let editable = ready && doc.is_some();
        if let Some(body) = self.edits.upgrade() {
            body.set_sensitive(editable);
        }
        for (weak, sensitive) in [
            (&self.refresh, ready),
            (&self.retry, editable),
            (&self.reset, editable),
            (
                &self.undo,
                ready && doc.as_ref().is_some_and(|d| d.undo_preview().is_some()),
            ),
        ] {
            if let Some(button) = weak.upgrade() {
                button.set_sensitive(sensitive);
            }
        }
    }

    pub(super) fn bind(self: &Rc<Self>, w: &RailCardWidgets, ro: bool) {
        self.enabled(false);
        if ro {
            return;
        }
        let loc = self.loc;
        let read = Rc::clone(self);
        w.card.connect_map(move |_| read.request(Action::Read, ""));
        let refresh = Rc::clone(self);
        w.refresh
            .connect_clicked(move |_| refresh.request(Action::Read, ""));
        let retry = Rc::clone(self);
        w.retry.connect_clicked(move |_| {
            retry.request(
                Action::Retry,
                tr(
                    loc,
                    "桌面已载入侧栏布局。",
                    "The desktop has loaded the rail layout.",
                ),
            )
        });
        let undo = Rc::clone(self);
        w.restore_btn.connect_clicked(move |btn| {
            if btn.is_sensitive() {
                undo.request(
                    Action::Undo,
                    tr(loc, "已撤销上次侧栏修改。", "Undid the last rail change."),
                );
            }
        });
        let defaults = Rc::clone(self);
        w.defaults_btn.connect_clicked(move |_| {
            // Restoring built-in switches never removes a hand-made probe.
            let next = RailLayoutConfig {
                capsules: defaults.state.borrow().capsules.clone(),
                ..Default::default()
            };
            defaults.request(
                Action::Set(next),
                tr(
                    loc,
                    "已恢复默认布局，并保留自定义状态胶囊。",
                    "Restored the layout and kept custom capsules.",
                ),
            );
        });
    }

    fn request(self: &Rc<Self>, action: Action, ok: &'static str) {
        if self.rt.gallery || self.rt.read_only_mode || !self.mapped() {
            return;
        }
        let reading = matches!(action, Action::Read);
        let previous = self.document.borrow().clone();
        if !reading && previous.is_none() {
            return;
        }
        if self.busy.replace(true) {
            if reading {
                self.refresh_again.set(true);
            }
            return;
        }
        let adding = matches!(&action,Action::Set(next) if next.capsules.len() > self.state.borrow().capsules.len());
        self.enabled(false);
        if let Some(label) = self.status.upgrade() {
            label.set_text(if reading {
                tr(self.loc, "正在读取侧栏布局…", "Reading rail layout…")
            } else {
                tr(self.loc, "正在应用侧栏布局…", "Applying rail layout…")
            });
        }
        let job = session::run(self.rt.socket_path.clone(), previous, action);
        let serial = self.serial.get().wrapping_add(1);
        self.serial.set(serial);
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(&self.rt, job, move |result| {
            if let Some(editor) = weak.upgrade().filter(|e| e.serial.get() == serial) {
                editor.finish(result, reading, adding, ok);
            }
        });
    }

    fn finish(
        self: &Rc<Self>,
        result: Result<(Document, Status), Error>,
        reading: bool,
        adding: bool,
        ok: &'static str,
    ) {
        let loc = self.loc;
        let mut retry = false;
        let message = match result {
            Ok((doc, status)) => {
                self.state.replace(doc.value().clone());
                self.document.replace(Some(doc));
                if adding {
                    for entry in [&self.label, &self.target] {
                        if let Some(input) = entry.upgrade() {
                            input.set_text("");
                        }
                    }
                }
                match status {
                    Status::Loaded => tr(
                        loc,
                        "每次更改都会自动保存，可撤销上一次修改。",
                        "Changes save automatically. You can undo the last edit.",
                    ),
                    Status::Accepted => ok,
                    Status::Unconfirmed => {
                        retry = true;
                        tr(
                            loc,
                            "布局已保存，桌面尚未确认。可重新应用。",
                            "Layout saved. The desktop has not confirmed it. You can reapply.",
                        )
                    }
                }
            }
            Err(problem) => {
                // Keep displaying only the last reviewed values. Require
                // a fresh read before another edit or undo can be made.
                self.document.replace(None);
                match problem {
                    Error::Read => tr(
                        loc,
                        "无法读取侧栏布局。请检查配置后刷新。",
                        "Cannot read the rail layout. Check the settings and refresh.",
                    ),
                    Error::Changed => tr(
                        loc,
                        "侧栏布局已在别处更改，请刷新。",
                        "The rail layout changed elsewhere. Refresh to review it.",
                    ),
                    Error::Write => tr(
                        loc,
                        "无法保存侧栏布局，请刷新后重试。",
                        "Could not save the rail layout. Refresh and try again.",
                    ),
                }
            }
        };
        if let Some(redraw) = self
            .redraw
            .borrow()
            .as_ref()
            .and_then(std::rc::Weak::upgrade)
        {
            redraw();
        }
        if let Some(btn) = self.retry.upgrade() {
            btn.set_visible(retry);
        }
        if let Some(status) = self.status.upgrade() {
            status.set_text(message);
        }
        self.busy.set(false);
        if self.refresh_again.replace(false) && self.mapped() {
            self.request(Action::Read, "");
            return;
        }
        self.enabled(true);
        if !reading && self.mapped() {
            self.coord.toast(message);
        }
    }
}

/// Wire the lunar date switch and all eight five-island visibility switches with `updating`
/// feedback suppression and `read_only_mode` guarding.
pub(super) fn wire_module_switches(
    w: &RailCardWidgets,
    state: &Rc<RefCell<RailLayoutConfig>>,
    updating: &Rc<Cell<bool>>,
    persist_cfg: &PersistCfgFn,
    ro: bool,
    loc: UiLocale,
) {
    let wire_switch = |sw: &gtk4::Switch,
                       field: fn(&mut RailLayoutConfig, bool),
                       ok_zh: &'static str,
                       ok_en: &'static str| {
        let st_ref = Rc::clone(state);
        let upd_ref = Rc::clone(updating);
        let persist_c = Rc::clone(persist_cfg);
        sw.connect_state_set(move |_, active| {
            if !ro && !upd_ref.get() {
                let mut next = st_ref.borrow().clone();
                field(&mut next, active);
                persist_c(next, tr(loc, ok_zh, ok_en));
            }
            glib::Propagation::Proceed
        });
    };

    wire_switch(
        &w.lunar_sw,
        |c, v| c.show_lunar_in_clock = v,
        "已更新农历显示。",
        "Updated lunar clock toggle.",
    );
    wire_switch(
        &w.ws_sw,
        |c, v| c.show_workspaces = v,
        "已更新工作区模块。",
        "Updated workspaces module.",
    );
    wire_switch(
        &w.apps_sw,
        |c, v| c.show_running_apps = v,
        "已更新应用栏模块。",
        "Updated running apps module.",
    );
    wire_switch(
        &w.media_sw,
        |c, v| c.show_media_capsule = v,
        "已更新媒体胶囊。",
        "Updated media capsule.",
    );
    wire_switch(
        &w.dots_sw,
        |c, v| c.show_activity_dots = v,
        "已更新状态微点。",
        "Updated activity dots.",
    );
    wire_switch(
        &w.tray_sw,
        |c, v| c.show_tray = v,
        "已更新系统托盘。",
        "Updated tray visibility.",
    );
    wire_switch(
        &w.batt_sw,
        |c, v| c.show_wireless_battery = v,
        "已更新外设电量。",
        "Updated peripheral battery.",
    );
    wire_switch(
        &w.perf_sw,
        |c, v| c.show_perf_button = v,
        "已更新性能按钮。",
        "Updated perf mode button.",
    );
    wire_switch(
        &w.ai_sw,
        |c, v| c.show_ai_button = v,
        "已更新助手按钮。",
        "Updated assistant button.",
    );
}
