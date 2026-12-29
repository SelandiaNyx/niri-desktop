//! Existing day/night plan section. Edits remain local until Save. One
//! pending action per card. Reload and validation run outside GTK. Applying a
//! saved plan is separate and never modifies the night-light temperature.

mod copy;
#[cfg(test)]
mod tests;
mod widgets;
mod worker;

use crate::runtime::{AppearanceStatus, StudioRuntime};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    AppearanceDocument, DayNightDocument, DayNightMode as Mode, DayNightSettings as Settings,
};
use std::{
    cell::{Cell, RefCell},
    io::ErrorKind,
    rc::Rc,
    sync::Arc,
};
use widgets::Widgets;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Read,
    Save,
    Undo,
    Apply,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status {
    Working(Action),
    Ready,
    Draft,
    Collision,
    ReadOnly,
    Saved {
        session: bool,
        undo: bool,
        off: bool,
    },
    Applied(bool),
    Failed(ErrorKind),
}

struct Work {
    action: Action,
    source: Option<Arc<DayNightDocument>>,
    target: Settings,
    appearance: Option<Arc<AppearanceDocument>>,
}

struct Editor {
    rt: StudioRuntime,
    loc: UiLocale,
    widgets: Widgets,
    source: RefCell<Option<Arc<DayNightDocument>>>,
    zone: RefCell<Option<glib::TimeZone>>,
    mode: Cell<Mode>,
    latitude_changed: Cell<bool>,
    hydrating: Cell<bool>,
    ticket: Cell<u64>,
    status: Cell<Status>,
}

impl Editor {
    fn draft(&self) -> Option<Settings> {
        let stored = self.source.borrow().as_ref()?.values();
        self.widgets
            .draft(self.mode.get(), stored, self.latitude_changed.get())
    }

    fn render(&self) {
        if self.hydrating.get() {
            return;
        }
        let status = self.status.get();
        let busy = matches!(status, Status::Working(_));
        let source = self.source.borrow().clone();
        let draft = self.draft();
        let dirty = source.as_ref().is_some_and(|s| Some(s.values()) != draft);
        let editable = source.is_some() && !self.rt.read_only_mode && !busy;
        let undo = source.as_ref().and_then(|s| s.undo_preview());
        let appearance = self.rt.appearance.reviewed();
        let ui = &self.widgets;
        ui.display(self.mode.get(), editable);
        ui.save.set_sensitive(editable && dirty && draft.is_some());
        ui.undo.set_sensitive(editable && !dirty && undo.is_some());
        ui.refresh.set_sensitive(!busy);
        ui.refresh.set_label(if dirty {
            tr(self.loc, "放弃草稿", "Discard draft")
        } else {
            tr(self.loc, "刷新", "Refresh")
        });
        ui.apply.set_sensitive(
            editable && !dirty && self.mode.get() != Mode::Off && appearance.is_some(),
        );
        ui.apply
            .set_tooltip_text((appearance.is_none() && !self.rt.read_only_mode).then(|| {
                tr(
                    self.loc,
                    "等待外观设置读取完成，或在外观中刷新后重试。",
                    "Wait for appearance settings to load or refresh Appearance first.",
                )
            }));
        ui.preview(draft, self.zone.borrow().as_ref(), self.loc);
        ui.undo_hint.set_visible(!dirty && undo.is_some());
        if let Some(previous) = undo {
            ui.undo_hint.set_text(&copy::summary(self.loc, previous));
        }
        let phase = if busy || source.is_none() {
            status
        } else if self.rt.read_only_mode {
            Status::ReadOnly
        } else if draft.is_none() {
            Status::Collision
        } else if dirty {
            Status::Draft
        } else {
            status
        };
        ui.status.set_text(phase.message(self.loc));
    }

    fn done(&self, ticket: u64, result: worker::Outcome) {
        if self.ticket.get() != ticket {
            return;
        }
        self.hydrating.set(true);
        self.source.replace(result.source);
        self.zone.replace(result.zone);
        self.status.set(result.status);
        self.latitude_changed.set(false);
        let stored = self
            .source
            .borrow()
            .as_ref()
            .map(|d| d.values())
            .unwrap_or_default();
        self.mode.set(stored.mode);
        self.widgets.load(stored);
        self.hydrating.set(false);
        self.render();
    }

    fn start(self: &Rc<Self>, action: Action) {
        if self.hydrating.get()
            || matches!(self.status.get(), Status::Working(_))
            || (self.rt.read_only_mode && action != Action::Read)
        {
            return;
        }
        let source = self.source.borrow().clone();
        let appearance = self.rt.appearance.reviewed();
        let draft = self.draft();
        if action != Action::Read {
            let (Some(source), Some(draft)) = (source.as_ref(), draft) else {
                return;
            };
            let dirty = draft != source.values();
            if (action == Action::Save) != dirty
                || (action == Action::Undo && source.undo_preview().is_none())
                || (action == Action::Apply && (draft.mode == Mode::Off || appearance.is_none()))
            {
                return;
            }
        }
        let work = Work {
            action,
            source,
            target: draft.unwrap_or_default(),
            appearance,
        };
        self.status.set(Status::Working(action));
        let ticket = self.ticket.get().saturating_add(1);
        self.ticket.set(ticket);
        self.render();
        let weak = Rc::downgrade(self);
        let rt = self.rt.clone();
        // If the page is rebuilt, refresh only the shared appearance model
        // after an immediate action. The old widget tree is never retained.
        self.rt.spawn_on_main(
            worker::run(
                work,
                self.rt.socket_path.clone(),
                niridesk_sys::state_root_dir,
            ),
            move |result| {
                if action == Action::Apply {
                    rt.refresh_appearance();
                }
                if let Some(editor) = weak.upgrade() {
                    editor.done(ticket, result);
                }
            },
        );
    }

    fn wire(self: &Rc<Self>) {
        let ui = &self.widgets;
        for (button, action) in [
            (&ui.save, Action::Save),
            (&ui.refresh, Action::Read),
            (&ui.undo, Action::Undo),
            (&ui.apply, Action::Apply),
        ] {
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(editor) = weak.upgrade() {
                    editor.start(action);
                }
            });
        }
        for field in &ui.clock {
            let weak = Rc::downgrade(self);
            field.connect_value_changed(move |_| {
                if let Some(editor) = weak.upgrade() {
                    editor.render();
                }
            });
        }
        let weak = Rc::downgrade(self);
        ui.latitude.connect_value_changed(move |_| {
            if let Some(editor) = weak.upgrade()
                && !editor.hydrating.get()
            {
                editor.latitude_changed.set(true);
                editor.render();
            }
        });
    }
}

pub(super) fn build_schedule_section(runtime: &StudioRuntime, loc: UiLocale) -> gtk4::Box {
    let controller = Rc::new(RefCell::new(std::rc::Weak::<Editor>::new()));
    let slot = Rc::clone(&controller);
    let (list, widgets) = Widgets::build(loc, move |mode| {
        if let Some(editor) = slot.borrow().upgrade()
            && !editor.hydrating.get()
        {
            editor.mode.set(mode);
            editor.render();
        }
    });
    let editor = Rc::new(Editor {
        rt: runtime.clone(),
        loc,
        widgets,
        source: RefCell::default(),
        zone: RefCell::default(),
        mode: Cell::default(),
        latitude_changed: Cell::default(),
        hydrating: Cell::default(),
        ticket: Cell::default(),
        status: Cell::new(Status::Ready),
    });
    controller.replace(Rc::downgrade(&editor));
    editor.wire();
    let weak = Rc::downgrade(&editor);
    let watch: Rc<dyn Fn(AppearanceStatus, bool)> = Rc::new(move |_, _| {
        if let Some(editor) = weak.upgrade() {
            editor.render();
        }
    });
    runtime.appearance.on_status(&watch);
    editor.start(Action::Read);
    list.connect_destroy(move |_| {
        let _lease = (&editor, &watch);
    });
    list
}
