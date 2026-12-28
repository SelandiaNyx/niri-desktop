//! Keep contextual help in the same surface as the controls. A Wayland
//! tooltip shares the parent frame clock but may present on a different
//! frame. A one-line caption also works for keyboard users and small screens.
//! The help text and its owner never keep the underlying row alive.

use gtk4::prelude::*;
use std::{cell::RefCell, rc::Rc};

use super::Controls;

pub(crate) struct Caption {
    label: glib::WeakRef<gtk4::Label>,
    original: String,
    active: RefCell<Option<Rc<str>>>,
}

impl Caption {
    pub(crate) fn new(label: &gtk4::Label) -> Rc<Self> {
        Rc::new(Self {
            label: label.downgrade(),
            original: label.text().to_string(),
            active: RefCell::new(None),
        })
    }

    fn set(&self, text: &Rc<str>, show: bool) {
        let Some(label) = self.label.upgrade() else {
            return;
        };
        // A leave/unmap event can arrive after a sibling gained focus, even
        // when both controls have the same accessible description.
        if show {
            self.active.replace(Some(text.clone()));
            label.set_text(text);
        } else if self
            .active
            .borrow()
            .as_ref()
            .is_some_and(|s| Rc::ptr_eq(s, text))
        {
            self.active.take();
            label.set_text(&self.original);
        }
    }

    pub(crate) fn describe(self: &Rc<Self>, widget: &impl IsA<gtk4::Widget>, text: &str) {
        let widget = widget.as_ref();
        widget.update_property(&[gtk4::accessible::Property::Description(text)]);
        let text: Rc<str> = text.into();
        let motion = gtk4::EventControllerMotion::new();
        let help = self.clone();
        let value = text.clone();
        motion.connect_enter(move |_, _, _| help.set(&value, true));
        let help = self.clone();
        let value = text.clone();
        motion.connect_leave(move |m| {
            help.set(&value, m.widget().is_some_and(|w| w.has_visible_focus()))
        });
        let pointer = motion.downgrade();
        widget.add_controller(motion);
        let help = self.clone();
        let value = text.clone();
        widget.connect_has_focus_notify(move |w| {
            help.set(
                &value,
                w.has_visible_focus() || pointer.upgrade().is_some_and(|m| m.contains_pointer()),
            )
        });
        let help = self.clone();
        widget.connect_unmap(move |_| help.set(&text, false));
    }
}

impl Controls {
    pub(crate) fn help_on(&self, label: &gtk4::Label) {
        self.caption.replace(Some(Caption::new(label)));
    }

    pub(crate) fn describe(&self, widget: &impl IsA<gtk4::Widget>, text: &str) {
        if let Some(caption) = self.caption.borrow().as_ref() {
            caption.describe(widget, text);
        } else {
            widget
                .as_ref()
                .update_property(&[gtk4::accessible::Property::Description(text)]);
        }
    }
}
