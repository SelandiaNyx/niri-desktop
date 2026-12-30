//! Application controls shared by the installed and performance pages. Store only
//! committed values in the window model. A widget may disappear between a click
//! and the worker result without losing a save or keeping the page alive.

mod commands;
pub(in crate::domains) mod cpu_editor;
pub(in crate::domains) mod custom_env;
mod recipe;
pub(crate) use recipe::{LaunchTools, build_recipe_row};
mod dialog;
mod help;
mod history;
pub(crate) use help::Caption;
pub(crate) mod pagination;
pub(in crate::domains) mod portal;
mod routing;
mod search;
mod windows;

use std::{cell::RefCell, rc::Rc};

use gtk4::prelude::*;
use niridesk_ipc::UiLocale;
use niridesk_sys::DesktopAppEntry;

use super::{DomainCoordinator, coordinator::Feedback};
use crate::runtime::{StudioRuntime, applications::AppRecord};

pub(crate) use routing::normalize_cpu_binding;
pub(crate) use search::matching_apps;

#[derive(Clone)]
pub(crate) struct Controls {
    caption: RefCell<Option<Rc<Caption>>>,
    dialog: glib::WeakRef<libadwaita::Dialog>,
    pub(crate) app: DesktopAppEntry,
    pub(crate) record: Rc<AppRecord>,
    pub(crate) rt: StudioRuntime,
    pub(crate) feedback: Feedback,
    pub(crate) loc: UiLocale,
}

impl Controls {
    pub(crate) fn new(
        app: &DesktopAppEntry,
        rt: &StudioRuntime,
        coord: &DomainCoordinator,
        loc: UiLocale,
    ) -> Rc<Self> {
        Self::from_feedback(app, rt, coord.feedback(), loc)
    }

    pub(crate) fn from_feedback(
        app: &DesktopAppEntry,
        rt: &StudioRuntime,
        feedback: Feedback,
        loc: UiLocale,
    ) -> Rc<Self> {
        Rc::new(Self {
            app: app.clone(),
            caption: RefCell::default(),
            dialog: glib::WeakRef::new(),
            record: rt.applications.record(&app.desktop_id),
            rt: rt.clone(),
            feedback,
            loc,
        })
    }

    /// The subscriber is owned by the GTK widget, never by the record. The
    /// renderer receives a temporary strong widget only for this update.
    pub(crate) fn bind<W>(&self, widget: &W, render: impl Fn(&W, &AppRecord) + 'static)
    where
        W: IsA<gtk4::Widget> + Clone + 'static,
    {
        let weak = widget.downgrade();
        let record = self.record.clone();
        let refresh: Rc<dyn Fn()> = Rc::new(move || {
            if let Some(widget) = weak.upgrade() {
                render(&widget, &record);
            }
        });
        refresh();
        self.record.changed.observe(&refresh);
        let subscription = RefCell::new(Some(refresh));
        widget.connect_destroy(move |_| {
            subscription.take();
        });
    }

    fn writable(&self) -> bool {
        !self.rt.read_only_mode && self.feedback.current() && !self.record.busy()
    }

    pub(crate) fn enable_when_idle<W>(&self, widget: &W)
    where
        W: IsA<gtk4::Widget> + Clone + 'static,
    {
        let read_only = self.rt.read_only_mode;
        self.bind(widget, move |w, record| {
            w.set_sensitive(!read_only && !record.busy())
        });
    }
}
