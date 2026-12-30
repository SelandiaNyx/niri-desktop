//! Shared form lifecycle for Studio's Niri layout, animation, overview,
//! gesture and input controls. Each form owns one draft over one captured
//! leaf. Never load files during widget construction or share writable
//! state between cards. Persistence and scope checks live in niridesk-sys.

mod actions;
mod controls;
mod copy;
#[cfg(test)]
mod tests;

use crate::domains::{DomainCoordinator, make_pill_button};
use crate::runtime::StudioRuntime;
use gtk4::prelude::*;
use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
pub(super) use niridesk_sys::system_ops::kdl_and_prefs::leaf::{Group, Key, Value};
use niridesk_sys::system_ops::kdl_and_prefs::leaf::{Issue, Review, Snapshot, Values};
use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
};

pub(super) use controls::ScaleSpec;
pub(super) use copy::{corners, title};

/// Forms on the same display page share only refresh notifications. On
/// another page, map reopens the graph instead. No global widget registry.
#[derive(Clone, Default)]
pub(super) struct Editors(Rc<RefCell<Vec<Weak<View>>>>);

type Render = fn(&gtk4::Box, &Form);

struct View {
    rt: StudioRuntime,
    coord: DomainCoordinator,
    loc: UiLocale,
    group: Group,
    render: Render,
    generation: u64,
    ticket: Cell<u64>,
    busy: Cell<bool>,
    peers: Editors,
    form: RefCell<Option<Form>>,
    source: RefCell<Option<Snapshot>>,
    dialog: RefCell<Option<glib::WeakRef<libadwaita::AlertDialog>>>,
    controls: glib::WeakRef<gtk4::Box>,
    actions: glib::WeakRef<gtk4::Box>,
    status: glib::WeakRef<gtk4::Label>,
    buttons: Buttons,
}

#[derive(Clone)]
struct Buttons {
    refresh: glib::WeakRef<gtk4::Button>,
    undo: glib::WeakRef<gtk4::Button>,
    save: glib::WeakRef<gtk4::Button>,
}

/// The only widget references captured in field signals are weak. No
/// implicit draft is constructed from a scale's default or dropdown index.
#[derive(Clone)]
pub(super) struct Form {
    pub(super) loc: UiLocale,
    baseline: Rc<Values>,
    pending: Rc<RefCell<Values>>,
    undo: bool,
    buttons: Buttons,
}

impl Form {
    fn new(loc: UiLocale, source: Option<&Snapshot>, buttons: Buttons) -> Self {
        let form = Self {
            loc,
            baseline: Rc::new(source.map(|s| s.values().clone()).unwrap_or_default()),
            pending: Rc::default(),
            undo: source.is_some_and(Snapshot::can_review_undo),
            buttons,
        };
        form.sync();
        form
    }

    pub(super) fn get(&self, key: Key) -> Option<&Value> {
        self.baseline.get(&key)
    }

    pub(super) fn set(&self, key: Key, value: Value) {
        let Some(before) = self.get(key) else {
            return;
        };
        if &value == before {
            self.pending.borrow_mut().remove(&key);
        } else {
            self.pending.borrow_mut().insert(key, value);
        }
        self.sync();
    }

    fn dirty(&self) -> bool {
        !self.pending.borrow().is_empty()
    }

    fn sync(&self) {
        let dirty = self.dirty();
        if let Some(button) = self.buttons.refresh.upgrade() {
            button.set_label(if dirty {
                tr(self.loc, "放弃草稿并刷新", "Discard & refresh")
            } else {
                tr(self.loc, "刷新", "Refresh")
            });
        }
        if let Some(button) = self.buttons.undo.upgrade() {
            button.set_sensitive(!dirty && self.undo);
            button.set_visible(self.undo);
        }
        if let Some(button) = self.buttons.save.upgrade() {
            button.set_sensitive(dirty);
        }
    }
}

impl Editors {
    pub(super) fn build(
        &self,
        rt: &StudioRuntime,
        coord: &DomainCoordinator,
        loc: UiLocale,
        group: Group,
        render: Render,
    ) -> gtk4::Box {
        let box_ = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        let controls = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        box_.append(&controls);
        let status = gtk4::Label::builder()
            .xalign(0.)
            .wrap(true)
            .wrap_mode(pango::WrapMode::WordChar)
            .width_chars(1)
            .build();
        status.add_css_class("nd-caption");
        box_.append(&status);
        let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let refresh = make_pill_button(tr(loc, "刷新", "Refresh"), false);
        let editor = make_pill_button(tr(loc, "配置编辑器", "Config editor"), false);
        let undo = make_pill_button(tr(loc, "撤销", "Undo"), false);
        let save = make_pill_button(tr(loc, "检查更改", "Review"), true);
        let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        spacer.set_hexpand(true);
        save.set_sensitive(false);
        undo.set_visible(false);
        actions.append(&refresh);
        actions.append(&editor);
        actions.append(&spacer);
        actions.append(&undo);
        actions.append(&save);
        box_.append(&actions);
        let buttons = Buttons {
            refresh: refresh.downgrade(),
            save: save.downgrade(),
            undo: undo.downgrade(),
        };
        if rt.read_only_mode {
            status.set_text(tr(
                loc,
                "只读预览，未读取个人配置。",
                "Read-only preview. Personal settings were not opened.",
            ));
            render(&controls, &Form::new(loc, None, buttons));
            box_.set_sensitive(false);
            return box_;
        }
        let view = Rc::new(View {
            rt: rt.clone(),
            coord: coord.clone(),
            loc,
            group,
            generation: coord.generation(),
            render,
            ticket: Cell::new(0),
            busy: Cell::new(false),
            peers: self.clone(),
            source: RefCell::new(None),
            form: RefCell::new(None),
            dialog: RefCell::new(None),
            controls: controls.downgrade(),
            status: status.downgrade(),
            actions: actions.downgrade(),
            buttons,
        });
        self.0.borrow_mut().push(Rc::downgrade(&view));
        let nav = coord.clone();
        editor.connect_clicked(move |_| nav.show_config(group.catalog()));
        let action = view.clone();
        refresh.connect_clicked(move |_| action.load(None));
        let action = view.clone();
        undo.connect_clicked(move |_| action.prepare(true));
        let action = view.clone();
        save.connect_clicked(move |_| action.prepare(false));
        let action = view.clone();
        status.connect_map(move |_| action.revisit());
        status.connect_unmap(move |_| {
            view.ticket.set(view.ticket.get().wrapping_add(1));
            let dialog = view.dialog.borrow_mut().take();
            if let Some(dialog) = dialog.and_then(|weak| weak.upgrade()) {
                dialog.force_close();
            }
        });
        box_
    }
}
