//! Shared widget, accessibility, Studio deep-jump, and weak-ref accordion helpers for
//! `Quick Control Deck`.
//!
//! - **What this module owns**: Small reusable GTK4 helpers shared by `audio_brightness`,
//!   `connectivity`, `power_theme`, `per_app_mixer`, `media_telemetry`, `focus_timer`, and
//!   [`super::QuickDeckSurface`].
//! - **Does NOT own**: Surface layout assembly (`mod.rs`) or keyboard navigation (`keyboard.rs`).
//! - **Lifecycle safety**: [`wire_accordion_button`] downgrades the trigger button, own revealer,
//!   and all 4 sibling `(Revealer, Button)` pairs so mutual-exclusion closures never form strong
//!   5-way GTK reference cycles.

use gtk4::prelude::*;
use niridesk_ipc::{ShellSurface, StudioTab, SurfaceAction};
use tokio::sync::mpsc::UnboundedSender;

use crate::state::UiEvent;

pub(super) fn set_active_class(widget: &impl IsA<gtk4::Widget>, active: bool) {
    if active {
        widget.as_ref().add_css_class("active");
    } else {
        widget.as_ref().remove_css_class("active");
    }
}

pub(super) fn set_accessible_tooltip(widget: &impl IsA<gtk4::Widget>, tip: &str) {
    let w = widget.as_ref();
    w.set_tooltip_text(Some(tip));
    w.update_property(&[gtk4::accessible::Property::Label(tip)]);
}

pub(super) fn apply_expander_pair(revealer: &gtk4::Revealer, btn: &gtk4::Button, open: bool) {
    revealer.set_reveal_child(open);
    btn.set_icon_name(if open {
        "pan-up-symbolic"
    } else {
        "pan-down-symbolic"
    });
    btn.update_state(&[gtk4::accessible::State::Expanded(Some(open))]);
    set_active_class(btn, open);
}

pub(super) fn make_ellipsized_list_row(text: &str) -> gtk4::Button {
    let btn = gtk4::Button::new();
    btn.add_css_class("nd-action-btn");
    btn.set_cursor_from_name(Some("pointer"));
    let lbl = gtk4::Label::new(Some(text));
    lbl.set_halign(gtk4::Align::Start);
    lbl.set_xalign(0.0);
    lbl.set_hexpand(true);
    lbl.set_ellipsize(pango::EllipsizeMode::End);
    lbl.set_max_width_chars(34);
    btn.set_child(Some(&lbl));
    set_accessible_tooltip(&btn, text);
    btn
}

pub(super) fn send_open_studio_card(
    tx: &UnboundedSender<UiEvent>,
    tab: StudioTab,
    card_id: &'static str,
) {
    let _ = tx.send(UiEvent::Surface {
        surface: ShellSurface::QuickDeck,
        action: SurfaceAction::Close,
    });
    let _ = tx.send(UiEvent::OpenStudioCard {
        tab,
        card_id: card_id.to_string(),
    });
}

pub(super) fn build_studio_jump_button(
    icon_name: &str,
    tab: StudioTab,
    card_id: &'static str,
    ui_tx: &UnboundedSender<UiEvent>,
) -> gtk4::Button {
    let btn = gtk4::Button::from_icon_name(icon_name);
    btn.add_css_class("nd-icon-btn");
    btn.set_valign(gtk4::Align::Center);
    btn.set_cursor_from_name(Some("pointer"));
    let tx = ui_tx.clone();
    btn.connect_clicked(move |_| {
        send_open_studio_card(&tx, tab, card_id);
    });
    btn
}

/// Wire a mutually exclusive inline drawer button using weak references across all sibling
/// `(Revealer, Button)` pairs so destroying the deck never leaks a 5-way reference cycle.
pub(super) fn wire_accordion_button(
    btn: &gtk4::Button,
    own_rev: &gtk4::Revealer,
    others: [(&gtk4::Revealer, &gtk4::Button); 4],
    on_open_event: Option<(UnboundedSender<UiEvent>, UiEvent)>,
    own_is_text_chip: bool,
) {
    let btn_weak = btn.downgrade();
    let own_weak = own_rev.downgrade();
    let other_weaks: [(glib::WeakRef<gtk4::Revealer>, glib::WeakRef<gtk4::Button>); 4] =
        others.map(|(r, b)| (r.downgrade(), b.downgrade()));
    btn.connect_clicked(move |_| {
        let (Some(btn_ref), Some(own_ref)) = (btn_weak.upgrade(), own_weak.upgrade()) else {
            return;
        };
        let next = !own_ref.reveals_child();
        if own_is_text_chip {
            own_ref.set_reveal_child(next);
            btn_ref.update_state(&[gtk4::accessible::State::Expanded(Some(next))]);
            set_active_class(&btn_ref, next);
        } else {
            apply_expander_pair(&own_ref, &btn_ref, next);
        }
        if next {
            for (r_weak, b_weak) in &other_weaks {
                let (Some(r), Some(b)) = (r_weak.upgrade(), b_weak.upgrade()) else {
                    continue;
                };
                if b.has_css_class("nd-chip") {
                    r.set_reveal_child(false);
                    b.update_state(&[gtk4::accessible::State::Expanded(Some(false))]);
                    set_active_class(&b, false);
                } else {
                    apply_expander_pair(&r, &b, false);
                }
            }
            if let Some((ref tx, ref ev)) = on_open_event {
                let _ = tx.send(ev.clone());
            }
        }
    });
}
