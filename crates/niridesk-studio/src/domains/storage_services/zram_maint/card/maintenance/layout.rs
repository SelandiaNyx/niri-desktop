//! Two compact rows with independent current and startup controls. The
//! text column wraps before switches or restore actions are squeezed out.
//! Each switch is labelled by both its job and the field it controls.

use super::{Field, Kind, UiLocale, messages};
use crate::domains::set_pointer;
use gtk4::{
    Orientation::{Horizontal, Vertical},
    prelude::*,
};
use niridesk_design::tr;

pub(super) struct Row {
    pub root: gtk4::Box,
    pub running: gtk4::Switch,
    pub startup: gtk4::Switch,
    pub badge: gtk4::Label,
    pub hint: gtk4::Label,
    pub feedback: gtk4::Label,
    pub undo: gtk4::Button,
}

fn caption(text: &str, class: &str) -> gtk4::Label {
    let label = gtk4::Label::builder()
        .label(text)
        .wrap(true)
        .xalign(0.)
        .hexpand(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .build();
    label.add_css_class(class);
    label
}

fn toggle(root: &gtk4::Box, title: &gtk4::Label, field: Field, loc: UiLocale) -> gtk4::Switch {
    let column = gtk4::Box::new(Vertical, 4);
    column.set_valign(gtk4::Align::Center);
    let label = gtk4::Label::new(Some(messages::field(field, loc)));
    label.add_css_class("nd-caption");
    let sw = gtk4::Switch::builder()
        .sensitive(false)
        .halign(gtk4::Align::Center)
        .build();
    // A disabled switch still looks like a measured "off". Keep a
    // placeholder until the manager has reported a concrete value.
    sw.set_visible(false);
    let absent = gtk4::Label::new(Some("—"));
    absent.add_css_class("nd-caption");
    let placeholder = absent.downgrade();
    sw.connect_visible_notify(move |widget| {
        if let Some(label) = placeholder.upgrade() {
            label.set_visible(!widget.get_visible());
        }
    });
    sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        title.upcast_ref(),
        label.upcast_ref(),
    ])]);
    set_pointer(&sw);
    column.append(&label);
    column.append(&sw);
    column.append(&absent);
    root.append(&column);
    sw
}

pub(super) fn row(kind: Kind, loc: UiLocale) -> Row {
    let root = gtk4::Box::new(Vertical, 5);
    root.add_css_class("nd-row");
    let line = gtk4::Box::new(Horizontal, 12);
    let details = gtk4::Box::new(Vertical, 3);
    details.set_hexpand(true);
    let heading = gtk4::Box::new(Horizontal, 7);
    let title = caption(messages::name(kind, loc), "nd-row-title");
    let badge = gtk4::Label::new(Some(tr(loc, "读取中", "Reading")));
    badge.add_css_class("nd-badge");
    badge.set_valign(gtk4::Align::Center);
    heading.append(&title);
    heading.append(&badge);
    details.append(&heading);
    details.append(&caption(messages::description(kind, loc), "nd-caption"));
    let hint = caption("", "nd-caption");
    hint.set_visible(false);
    details.append(&hint);
    line.append(&details);
    let running = toggle(&line, &title, Field::Running, loc);
    let startup = toggle(&line, &title, Field::Startup, loc);
    root.append(&line);

    let footer = gtk4::Box::new(Horizontal, 8);
    let feedback = caption("", "nd-caption");
    feedback.set_visible(false);
    let undo = gtk4::Button::with_label(tr(loc, "恢复开关", "Restore switch"));
    undo.add_css_class("nd-pill-btn");
    undo.set_visible(false);
    undo.set_valign(gtk4::Align::Center);
    set_pointer(&undo);
    footer.append(&feedback);
    footer.append(&undo);
    root.append(&footer);
    Row {
        root,
        running,
        startup,
        badge,
        hint,
        feedback,
        undo,
    }
}
