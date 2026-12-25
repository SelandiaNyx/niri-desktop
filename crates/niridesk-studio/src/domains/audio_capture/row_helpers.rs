//! Compact row-grammar widget helpers shared across all 4 Domain 4 (`AudioCapture`) sub-tabs.
//!
//! - **Owns**: Icon-only mute buttons/toggles (`MuteKind`, `mute_icon_name`, `mute_action_label`,
//!   `sync_mute_button`, `build_mute_button`, `build_mute_toggle`), `build_icon_pill`,
//!   `build_compact_dropdown`, `clear_list_after`, `build_list_note_row`, `append_row_caption`,
//!   and `set_switch_pointer`.
//! - **Does NOT own**: Audio snapshot state, listener registries (see `shared_state.rs`), or
//!   sub-tab workspace wiring (see `workspace.rs`).
//! - **Design & width boundary**: Closed dropdown buttons and wrapping note rows explicitly bound
//!   natural width (`max_width_chars`) so long hardware/profile names never widen Studio past its
//!   728px horizontal budget.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use crate::domains::{ListRow, safe_icon, set_pointer};

/// Natural-width cap (chars) for wrapping note-row captions.
const NOTE_ROW_MAX_CHARS: i32 = 40;

pub(in crate::domains) fn set_switch_pointer(sw: &gtk4::Switch) {
    set_pointer(sw);
}

/// Which audio endpoint an icon-only mute toggle controls (drives icon + tooltip copy).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::domains) enum MuteKind {
    Output,
    Microphone,
    Stream,
}

/// Symbolic icon for a mute toggle. Microphone uses the dedicated muted-sensitivity glyph so a
/// muted mic is never visually confused with a muted speaker.
pub(super) const fn mute_icon_name(kind: MuteKind, muted: bool) -> &'static str {
    match (kind, muted) {
        (MuteKind::Microphone, false) => "audio-input-microphone-symbolic",
        (MuteKind::Microphone, true) => "microphone-sensitivity-muted-symbolic",
        (_, false) => "audio-volume-high-symbolic",
        (_, true) => "audio-volume-muted-symbolic",
    }
}

/// Pure single-language tooltip / accessible label describing the action a click performs.
pub(super) fn mute_action_label(kind: MuteKind, muted: bool, loc: UiLocale) -> &'static str {
    match (kind, muted) {
        (MuteKind::Output, false) => tr(loc, "静音主输出", "Mute output"),
        (MuteKind::Output, true) => tr(loc, "取消主输出静音", "Unmute output"),
        (MuteKind::Microphone, false) => tr(loc, "静音麦克风", "Mute microphone"),
        (MuteKind::Microphone, true) => tr(loc, "取消麦克风静音", "Unmute microphone"),
        (MuteKind::Stream, false) => tr(loc, "静音该应用", "Mute this app"),
        (MuteKind::Stream, true) => tr(loc, "取消该应用静音", "Unmute this app"),
    }
}

/// Swap the glyph, tooltip and accessible label of an icon-only mute toggle in place.
/// Works for both `gtk4::Button` and `gtk4::ToggleButton` (subclass of `Button`).
pub(in crate::domains) fn sync_mute_button(
    btn: &impl IsA<gtk4::Button>,
    kind: MuteKind,
    muted: bool,
    loc: UiLocale,
) {
    let fallback = if muted {
        "audio-volume-muted-symbolic"
    } else {
        "audio-volume-high-symbolic"
    };
    let img = safe_icon(Some(mute_icon_name(kind, muted)), fallback);
    img.set_pixel_size(16);
    let b = btn.upcast_ref::<gtk4::Button>();
    b.set_child(Some(&img));
    let tip = mute_action_label(kind, muted, loc);
    b.set_tooltip_text(Some(tip));
    b.update_property(&[gtk4::accessible::Property::Label(tip)]);
}

/// Compact `28px` icon-only mute button (`.nd-pill-btn.icon-only`).
pub(in crate::domains) fn build_mute_button(kind: MuteKind, muted: bool, loc: UiLocale) -> gtk4::Button {
    let btn = gtk4::Button::new();
    btn.add_css_class("nd-pill-btn");
    btn.add_css_class("icon-only");
    btn.set_valign(gtk4::Align::Center);
    set_pointer(&btn);
    sync_mute_button(&btn, kind, muted, loc);
    btn
}

/// Compact `28px` icon-only mute toggle (`.nd-pill-btn.icon-only`, `:checked` == muted).
pub(in crate::domains) fn build_mute_toggle(kind: MuteKind, muted: bool, loc: UiLocale) -> gtk4::ToggleButton {
    let btn = gtk4::ToggleButton::new();
    btn.add_css_class("nd-pill-btn");
    btn.add_css_class("icon-only");
    btn.set_valign(gtk4::Align::Center);
    btn.set_active(muted);
    set_pointer(&btn);
    sync_mute_button(&btn, kind, muted, loc);
    btn
}

/// Compact `28px` icon-only action button (refresh / copy / open folder) with a mandatory
/// single-language tooltip doubling as its accessible label.
pub(in crate::domains) fn build_icon_pill(icon_name: &str, fallback: &str, tooltip: &str) -> gtk4::Button {
    let img = safe_icon(Some(icon_name), fallback);
    img.set_pixel_size(16);
    let btn = gtk4::Button::builder().child(&img).build();
    btn.add_css_class("nd-pill-btn");
    btn.add_css_class("icon-only");
    btn.set_valign(gtk4::Align::Center);
    btn.set_tooltip_text(Some(tooltip));
    btn.update_property(&[gtk4::accessible::Property::Label(tooltip)]);
    set_pointer(&btn);
    btn
}

/// `DropDown` whose closed button ellipsizes long hardware/profile names at `max_chars` (so it never
/// widens its row or the Studio window), while the popup list still shows every full label.
pub(in crate::domains) fn build_compact_dropdown(labels: &[String], max_chars: i32) -> gtk4::DropDown {
    let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
    let dd = gtk4::DropDown::from_strings(&refs);
    dd.set_valign(gtk4::Align::Center);

    let make_factory = |ellipsize: bool| {
        let factory = gtk4::SignalListItemFactory::new();
        factory.connect_setup(move |_, obj| {
            if let Some(item) = obj.downcast_ref::<gtk4::ListItem>() {
                let lbl = gtk4::Label::new(None);
                lbl.set_halign(gtk4::Align::Start);
                lbl.set_xalign(0.0);
                if ellipsize {
                    lbl.set_ellipsize(pango::EllipsizeMode::End);
                    lbl.set_width_chars(1);
                    lbl.set_max_width_chars(max_chars.max(4));
                }
                item.set_child(Some(&lbl));
            }
        });
        factory.connect_bind(|_, obj| {
            if let Some(item) = obj.downcast_ref::<gtk4::ListItem>()
                && let Some(str_obj) = item.item().and_downcast::<gtk4::StringObject>()
                && let Some(lbl) = item.child().and_downcast::<gtk4::Label>()
            {
                lbl.set_text(&str_obj.string());
            }
        });
        factory
    };
    dd.set_factory(Some(&make_factory(true)));
    dd.set_list_factory(Some(&make_factory(false)));
    set_pointer(&dd);
    dd
}

/// Remove every child of a `.nd-list` after the first `keep` rows (e.g. preserve a pinned master
/// volume row while rebuilding the device rows below it).
pub(in crate::domains) fn clear_list_after(list: &gtk4::Box, keep: usize) {
    let mut idx = 0_usize;
    let mut child = list.first_child();
    while let Some(c) = child {
        let next = c.next_sibling();
        if idx >= keep {
            list.remove(&c);
        }
        idx += 1;
        child = next;
    }
}

/// Calm inline caption row for empty / unavailable states inside a `.nd-list` (no giant empty box).
pub(in crate::domains) fn build_list_note_row(text: &str) -> gtk4::Box {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    row.add_css_class("nd-row");
    let lbl = gtk4::Label::new(Some(text));
    lbl.add_css_class("nd-caption");
    lbl.set_wrap(true);
    lbl.set_xalign(0.0);
    lbl.set_hexpand(true);
    // Bounded natural width so an empty-state note never forces a responsive grid to 1 column;
    // the label still wraps across the full allocated width.
    lbl.set_max_width_chars(NOTE_ROW_MAX_CHARS);
    row.append(&lbl);
    row
}

/// Attach an extra single-line caption under a [`ListRow`]'s title/subtitle column.
pub(in crate::domains) fn append_row_caption(row: &ListRow, caption: &gtk4::Label) {
    caption.add_css_class("nd-caption");
    caption.set_halign(gtk4::Align::Fill);
    caption.set_xalign(0.0);
    caption.set_single_line_mode(true);
    caption.set_ellipsize(pango::EllipsizeMode::End);
    caption.set_width_chars(1);
    if let Some(col) = row.title.parent().and_downcast::<gtk4::Box>() {
        col.append(caption);
    }
}
