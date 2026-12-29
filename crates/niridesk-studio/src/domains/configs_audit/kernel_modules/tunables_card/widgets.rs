//! Native memory controls in the existing list and pill styles. Quick
//! presets only populate a draft. Custom values are opt-in per field and
//! never inferred from an absent boot rule or an unavailable kernel node.

use super::{Edit, Field, Group, Scope, UiLocale, labels};
use crate::domains::{build_list, build_list_row, make_pill_button, set_pointer};
use gtk4::prelude::*;
use niridesk_design::tr;

pub(super) enum Input {
    Decimal(gtk4::Entry),
    Mode(gtk4::DropDown),
}

pub(super) struct Control {
    pub field: Field,
    pub selected: gtk4::CheckButton,
    pub input: Input,
}

pub(super) struct Widgets {
    pub badge: gtk4::Label,
    pub current: gtk4::Label,
    pub saved: gtk4::Label,
    pub presets: Vec<(gtk4::Button, Edit)>,
    pub draft: gtk4::Label,
    pub details: gtk4::Expander,
    pub controls: Vec<Control>,
    pub actions: gtk4::Box,
    pub apply_now: gtk4::Button,
    pub save: gtk4::Button,
    pub discard: gtk4::Button,
    pub previous: gtk4::Box,
    pub undo_now: gtk4::Button,
    pub undo_boot: gtk4::Button,
    pub review: gtk4::Box,
    pub planned: gtk4::Label,
    pub back: gtk4::Button,
    pub approve: gtk4::Button,
    pub message: gtk4::Label,
}

pub(super) fn caption(text: &str) -> gtk4::Label {
    let w = gtk4::Label::new(Some(text));
    w.add_css_class("nd-caption");
    w.set_hexpand(true);
    w.set_wrap(true);
    w.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    w.set_xalign(0.);
    w.set_width_chars(1);
    w
}

pub(super) fn choices(group: Group, loc: UiLocale) -> Vec<(&'static str, Edit)> {
    use Field::*;
    let mut presets = Vec::new();
    match group {
        Group::HugePages => {
            for (label, mode, defrag) in [
                (tr(loc, "按需", "On request"), "madvise", "defer+madvise"),
                (tr(loc, "始终", "Always"), "always", "madvise"),
                (tr(loc, "不自动启用", "Manual only"), "never", "never"),
            ] {
                if let Ok(edit) = Edit::new(group, [(Enabled, mode), (Defrag, defrag)]) {
                    presets.push((label, edit));
                }
            }
        }
        Group::VirtualMemory => {
            for (label, maps, cache) in [
                (tr(loc, "日常", "Everyday"), "262144", "100"),
                (tr(loc, "游戏", "Gaming"), "1048576", "50"),
            ] {
                if let Ok(edit) = Edit::new(
                    group,
                    [(Swappiness, "60"), (MapCount, maps), (CachePressure, cache)],
                ) {
                    presets.push((label, edit));
                }
            }
        }
    }
    presets
}

fn control(field: Field, loc: UiLocale, body: &gtk4::Box) -> Control {
    let name = labels::field(field, loc);
    let line = build_list_row(None, name, Some(labels::hint(field, loc)), false);
    let selected = gtk4::CheckButton::new();
    let include = format!("{} · {name}", tr(loc, "包含此项", "Include setting"));
    selected.update_property(&[gtk4::accessible::Property::Label(&include)]);
    selected.set_tooltip_text(Some(&include));
    set_pointer(&selected);
    let input = if let Some((min, max)) = field.bounds() {
        // Don't let a spin button silently clamp or revert invalid text
        // between editing and pressing Review. Validate the complete entry.
        let entry = gtk4::Entry::new();
        entry.add_css_class("nd-tabular");
        entry.set_width_chars(11);
        entry.set_max_width_chars(14);
        entry.set_input_purpose(gtk4::InputPurpose::Digits);
        entry.set_tooltip_text(Some(&format!("{min} – {max}")));
        entry.update_property(&[gtk4::accessible::Property::Label(name)]);
        line.trailing.append(&entry);
        Input::Decimal(entry)
    } else {
        let menu = gtk4::DropDown::from_strings(&[labels::unavailable(loc)]);
        menu.update_property(&[gtk4::accessible::Property::Label(name)]);
        line.trailing.append(&menu);
        Input::Mode(menu)
    };
    line.trailing.append(&selected);
    body.append(&line.root);
    Control {
        field,
        selected,
        input,
    }
}

pub(super) fn build(group: Group, loc: UiLocale) -> (gtk4::Box, gtk4::Button, Widgets) {
    let body = gtk4::Box::new(gtk4::Orientation::Vertical, 5);
    let name = labels::name(group, loc);
    let head = build_list_row(None, name, None, false);
    let badge = gtk4::Label::new(None);
    let reload = make_pill_button(tr(loc, "重新读取", "Reload"), false);
    reload.update_property(&[gtk4::accessible::Property::Label(&format!(
        "{} · {name}",
        tr(loc, "重新读取", "Reload")
    ))]);
    head.trailing.append(&badge);
    head.trailing.append(&reload);
    body.append(&head.root);

    let current = caption("");
    let saved = caption("");
    body.append(&current);
    body.append(&saved);
    let row = build_list_row(None, tr(loc, "预设", "Presets"), None, false);
    let buttons = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
    buttons.add_css_class("nd-segmented");
    buttons.add_css_class("linked");
    let presets = choices(group, loc)
        .into_iter()
        .map(|(name, edit)| {
            let pill = make_pill_button(name, false);
            buttons.append(&pill);
            (pill, edit)
        })
        .collect();
    row.trailing.append(&buttons);
    body.append(&row.root);

    let details = gtk4::Expander::new(Some(tr(loc, "逐项调整", "Adjust individual values")));
    let fields = build_list();
    fields.append(&caption(tr(
        loc,
        "勾选要调整的项目。编辑数值会自动勾选。",
        "Check the settings to change. Editing a value checks it automatically.",
    )));
    let controls = group
        .fields()
        .iter()
        .map(|&field| control(field, loc, &fields))
        .collect();
    details.set_child(Some(&fields));
    body.append(&details);
    let draft = caption("");
    body.append(&draft);

    let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let apply_now = make_pill_button(tr(loc, "预览即时调整", "Review live change"), true);
    let save = make_pill_button(tr(loc, "预览开机设置", "Review startup"), false);
    let discard = make_pill_button(tr(loc, "放弃草稿", "Discard"), false);
    actions.append(&apply_now);
    actions.append(&save);
    actions.append(&discard);
    body.append(&actions);

    let previous = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let undo_now = make_pill_button(tr(loc, "撤销即时调整", "Undo live change"), false);
    let undo_boot = make_pill_button(tr(loc, "撤销开机设置", "Undo startup change"), false);
    previous.append(&undo_now);
    previous.append(&undo_boot);
    body.append(&previous);

    let review = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let planned = caption("");
    planned.set_selectable(true);
    review.append(&planned);
    let consent = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let back = make_pill_button(tr(loc, "返回", "Back"), false);
    let approve = make_pill_button(tr(loc, "授权", "Authorize"), true);
    consent.append(&back);
    consent.append(&approve);
    review.append(&consent);
    body.append(&review);
    let message = caption("");
    body.append(&message);
    (
        body,
        reload,
        Widgets {
            badge,
            current,
            saved,
            presets,
            draft,
            details,
            controls,
            actions,
            apply_now,
            save,
            discard,
            previous,
            undo_now,
            undo_boot,
            review,
            planned,
            back,
            approve,
            message,
        },
    )
}

impl Widgets {
    pub fn targets(&self) -> [(&gtk4::Button, Scope, bool); 4] {
        [
            (&self.apply_now, Scope::Live, false),
            (&self.save, Scope::Startup, false),
            (&self.undo_now, Scope::Live, true),
            (&self.undo_boot, Scope::Startup, true),
        ]
    }
}
