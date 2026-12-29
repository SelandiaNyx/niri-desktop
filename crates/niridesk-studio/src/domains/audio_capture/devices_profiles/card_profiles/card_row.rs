//! Domain 4 profile rows. Dropdowns and codec shortcuts are proposals only.
//! Keep the verified mode selected while awaiting confirmation, on Escape,
//! or on failure. UI labels never substitute for exact raw profile names.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{AudioCardInfo, AudioCardProfileInfo};
use std::{cell::RefCell, rc::Rc};

use super::super::super::{build_compact_dropdown, build_icon_pill, build_list_note_row};
use super::super::routing_card::PROFILE_DROPDOWN_MAX_CHARS;
use super::labels_sanitize::{
    PROFILE_LABEL_MAX_CHARS, format_card_subtitle, format_profile_dropdown_label,
    sanitize_card_title, sanitize_display_text,
};
use crate::domains::{WeakSegmentedControl, build_list_row, build_segmented, safe_icon};

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Choice {
    Switch(String),
    Undo,
}

type Propose = Rc<dyn Fn(Choice)>;

pub(super) fn build(
    card: &AudioCardInfo,
    editable: bool,
    undo: bool,
    loc: UiLocale,
    propose: Propose,
) -> gtk4::Box {
    let row = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    row.add_css_class("nd-row");
    let (subtitle, is_user) = format_card_subtitle(card, loc);
    // Same-name USB adapters are common. Keep their native indices visible
    // even when the title is ellipsized.
    let title = format!("#{} · {}", card.index, sanitize_card_title(card));
    let head = build_list_row(None, &title, Some(&subtitle), false);
    head.root.remove_css_class("nd-row");
    head.title.add_css_class("nd-user-content");
    // Show the exact local mode even if the server assigns an unqualified
    // Bluetooth profile name or the current profile cannot be selected again.
    if let Some(active) = card.active_profile_info() {
        let details = super::confirmation::summary(loc, tr(loc, "当前", "Current"), active);
        head.title
            .set_tooltip_text(Some(&format!("{title}\n{details}")));
    }
    if is_user && let Some(label) = &head.subtitle {
        label.add_css_class("nd-user-content");
    }
    if let Some(inner) = head.root.downcast_ref::<gtk4::Box>() {
        let icon = safe_icon(card.icon_name.as_deref(), card.bus.icon_name());
        icon.set_pixel_size(16);
        icon.add_css_class("nd-nav-icon");
        icon.set_valign(gtk4::Align::Center);
        inner.prepend(&icon);
    }
    row.append(&head.root);

    let editable = editable && card.active_profile_info().is_some();
    if undo && editable {
        let button = build_icon_pill(
            "edit-undo-symbolic",
            "go-previous-symbolic",
            tr(
                loc,
                "撤销这张声卡的上次切换",
                "Undo the last change to this card",
            ),
        );
        let request = propose.clone();
        button.connect_clicked(move |_| request(Choice::Undo));
        head.trailing.append(&button);
    }
    head.trailing
        .append(&dropdown(card, editable, loc, propose.clone()));
    if !editable {
        row.append(&build_list_note_row(tr(
            loc,
            "无法核实声卡身份或当前模式，仅显示已知信息。",
            "Card identity or current mode is unknown. Only verified details are shown.",
        )));
    } else if card.is_bluetooth() {
        append_codecs(&row, card, loc, propose);
    }
    row
}

fn dropdown(
    card: &AudioCardInfo,
    editable: bool,
    loc: UiLocale,
    propose: Propose,
) -> gtk4::DropDown {
    let mut labels = Vec::new();
    let mut names = Vec::new();
    let mut current = 0;
    let mut has_user = false;
    if card.active_profile_info().is_none() {
        // GTK selects item 0 when the model is realized. An actual placeholder
        // prevents an unknown active mode from appearing to be the first mode.
        labels.push(tr(loc, "当前模式未知", "Unknown mode").into());
        names.push(None);
    }
    for p in card.profiles.iter().filter(|p| p.available || p.active) {
        let (text, is_user) = format_profile_dropdown_label(p, loc);
        let text = if is_user {
            sanitize_display_text(&text, PROFILE_LABEL_MAX_CHARS + 32)
        } else {
            text
        };
        let usable = niridesk_sys::validate_profile_name(&p.name).is_ok();
        if !p.active && !usable {
            continue;
        }
        let text = if text.is_empty() {
            tr(loc, "未命名模式", "Unnamed mode").to_owned()
        } else {
            text
        };
        // Preserve access to different ports sharing a vendor caption.
        let text = if labels.contains(&text) {
            has_user = true;
            format!("#{} · {text}", labels.len() + 1)
        } else {
            text
        };
        has_user |= is_user;
        if p.active {
            current = names.len() as u32;
        }
        labels.push(text);
        names.push((p.available && !p.active && usable).then(|| p.name.clone()));
    }
    let combo = build_compact_dropdown(&labels, PROFILE_DROPDOWN_MAX_CHARS);
    if has_user {
        combo.add_css_class("nd-user-content");
    }
    let tip = tr(loc, "预览声卡模式切换", "Review a card profile change");
    combo.set_tooltip_text(Some(tip));
    combo.update_property(&[gtk4::accessible::Property::Label(tip)]);
    combo.set_selected(current);
    combo.set_sensitive(editable && names.iter().any(Option::is_some));
    combo.connect_selected_notify(move |dropdown| {
        let position = dropdown.selected();
        if position == current {
            return;
        }
        dropdown.set_selected(current);
        if editable && let Some(Some(name)) = names.get(position as usize) {
            propose(Choice::Switch(name.clone()));
        }
    });
    combo
}

fn append_codecs(row: &gtk4::Box, card: &AudioCardInfo, loc: UiLocale, propose: Propose) {
    let candidates: Vec<_> = card
        .profiles
        .iter()
        .filter(|p| (p.available || p.active) && p.bluetooth_codec.is_some())
        .collect();
    // Multiple raw profiles can share the same codec. Never choose one by
    // list order: these stay independently available in the full dropdown.
    let shortcuts: Vec<_> = candidates
        .iter()
        .copied()
        .filter(|p| {
            candidates
                .iter()
                .filter(|q| q.bluetooth_codec == p.bluetooth_codec)
                .count()
                == 1
        })
        .collect();
    for group in shortcuts.chunks(3) {
        let line = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        line.set_margin_start(26);
        let title = gtk4::Label::new(Some(tr(loc, "蓝牙模式", "Bluetooth")));
        title.add_css_class("nd-caption");
        line.append(&title);
        line.append(&segment(group, propose.clone()));
        row.append(&line);
    }
}

fn segment(profiles: &[&AudioCardProfileInfo], propose: Propose) -> gtk4::Box {
    let current = profiles.iter().position(|p| p.active);
    let options: Vec<_> = profiles
        .iter()
        .enumerate()
        .filter_map(|(i, p)| {
            let codec = p.bluetooth_codec?;
            Some((i, codec.short_label(), None))
        })
        .collect();
    let raw: Vec<_> = profiles.iter().map(|p| p.name.clone()).collect();
    let slot = Rc::new(RefCell::new(None::<WeakSegmentedControl<usize>>));
    let previous = slot.clone();
    let control = build_segmented(&options, current.unwrap_or(usize::MAX), move |i| {
        if Some(i) == current {
            return;
        }
        if let Some(control) = previous.borrow().as_ref() {
            if let Some(active) = current {
                control.set_active(active);
            } else {
                control.clear_active();
            }
        }
        if let Some(name) = raw.get(i) {
            propose(Choice::Switch(name.clone()));
        }
    });
    slot.replace(Some(control.downgrade()));
    control.container.add_css_class("nd-user-content");
    for (i, p) in profiles.iter().enumerate() {
        control.set_option_sensitive(i, p.available);
    }
    control.container
}
