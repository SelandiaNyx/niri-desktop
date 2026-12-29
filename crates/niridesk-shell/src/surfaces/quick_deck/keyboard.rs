//! Capture-phase keyboard navigation and `Escape` accordion collapse controller for
//! `Quick Control Deck`.
//!
//! - **What this module owns**: `Esc` progressive drawer collapse / surface dismissal, `Tab` /
//!   `Up` / `Down` dynamic focus ring stepping, and `Left` / `Right` slider stepping & bento
//!   horizontal-row traversal.
//! - **Does NOT own**: Widget construction (`mod.rs`) or initial focus grab helpers
//!   (`surfaces/mod.rs`).
//! - **Lifecycle safety**: Every GTK handle captured by the `EventControllerKey` closure
//!   (window, card, sliders, all 5 expander pairs, and every horizontal-row widget) is stored as
//!   a `glib::WeakRef` to break the `window -> EventControllerKey -> window + children` cycle.

use gtk4::prelude::*;
use niridesk_ipc::{ShellSurface, SurfaceAction};
use tokio::sync::mpsc::UnboundedSender;

use super::audio_brightness::AudioBrightnessSection;
use super::connectivity::ConnectivitySection;
use super::focus_timer::FocusTimerSection;
use super::helpers::{apply_expander_pair, set_active_class};
use crate::state::UiEvent;

/// Borrowed target references wired into [`install_deck_keyboard_controller`].
pub(super) struct DeckKeyboardTargets<'a> {
    pub card: &'a gtk4::Box,
    pub audio_brightness: &'a AudioBrightnessSection,
    pub connectivity: &'a ConnectivitySection,
    pub focus_timer: &'a FocusTimerSection,
    pub horizontal_rows: Vec<Vec<gtk4::Widget>>,
}

pub(super) fn install_deck_keyboard_controller(
    window: &gtk4::ApplicationWindow,
    targets: DeckKeyboardTargets<'_>,
    ui_tx: UnboundedSender<UiEvent>,
) {
    let win_weak = window.downgrade();
    let card_weak = targets.card.downgrade();
    let vs_weak = targets.audio_brightness.vol_scale.downgrade();
    let bs_weak = targets.audio_brightness.brightness.scale.downgrade();
    let bs_key = targets.audio_brightness.brightness.key.clone();
    let sink_rev_weak = targets.audio_brightness.sink_revealer.downgrade();
    let sink_btn_weak = targets.audio_brightness.sink_expand_btn.downgrade();
    let apps_rev_weak = targets.audio_brightness.per_app_mixer.revealer.downgrade();
    let apps_btn_weak = targets
        .audio_brightness
        .per_app_mixer
        .expand_btn
        .downgrade();
    let wifi_rev_weak = targets.connectivity.wifi_revealer.downgrade();
    let wifi_btn_weak = targets.connectivity.wifi_expand_btn.downgrade();
    let bt_rev_weak = targets.connectivity.bt_revealer.downgrade();
    let bt_btn_weak = targets.connectivity.bt_expand_btn.downgrade();
    let focus_rev_weak = targets.focus_timer.controls_revealer.downgrade();
    let focus_btn_weak = targets.focus_timer.expand_btn.downgrade();
    let horizontal_row_weaks: Vec<Vec<glib::WeakRef<gtk4::Widget>>> = targets
        .horizontal_rows
        .into_iter()
        .map(|row| row.into_iter().map(|w| w.downgrade()).collect())
        .collect();

    let key_ctrl = gtk4::EventControllerKey::new();
    key_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
    key_ctrl.connect_key_pressed(move |_, keyval, _, state| {
        let (Some(win_ref), Some(card_ref)) = (win_weak.upgrade(), card_weak.upgrade()) else {
            return glib::Propagation::Proceed;
        };
        let shift = state.contains(gdk4::ModifierType::SHIFT_MASK);

        if keyval == gdk4::Key::Escape {
            let collapsed_anchor = if let (Some(apps_rev), Some(apps_btn)) =
                (apps_rev_weak.upgrade(), apps_btn_weak.upgrade())
                && apps_rev.reveals_child()
            {
                apps_rev.set_reveal_child(false);
                apps_btn.update_state(&[gtk4::accessible::State::Expanded(Some(false))]);
                set_active_class(&apps_btn, false);
                Some(apps_btn)
            } else if let (Some(sink_rev), Some(sink_btn)) =
                (sink_rev_weak.upgrade(), sink_btn_weak.upgrade())
                && sink_rev.reveals_child()
            {
                apply_expander_pair(&sink_rev, &sink_btn, false);
                Some(sink_btn)
            } else if let (Some(wifi_rev), Some(wifi_btn)) =
                (wifi_rev_weak.upgrade(), wifi_btn_weak.upgrade())
                && wifi_rev.reveals_child()
            {
                apply_expander_pair(&wifi_rev, &wifi_btn, false);
                Some(wifi_btn)
            } else if let (Some(bt_rev), Some(bt_btn)) =
                (bt_rev_weak.upgrade(), bt_btn_weak.upgrade())
                && bt_rev.reveals_child()
            {
                apply_expander_pair(&bt_rev, &bt_btn, false);
                Some(bt_btn)
            } else if let (Some(focus_rev), Some(focus_btn)) =
                (focus_rev_weak.upgrade(), focus_btn_weak.upgrade())
                && focus_rev.reveals_child()
            {
                apply_expander_pair(&focus_rev, &focus_btn, false);
                Some(focus_btn)
            } else {
                None
            };
            if let Some(anchor) = collapsed_anchor {
                let _ = anchor.grab_focus();
                return glib::Propagation::Stop;
            }
            let _ = ui_tx.send(UiEvent::Surface {
                surface: ShellSurface::QuickDeck,
                action: SurfaceAction::Close,
            });
            return glib::Propagation::Stop;
        }

        if keyval == gdk4::Key::Tab
            || keyval == gdk4::Key::ISO_Left_Tab
            || keyval == gdk4::Key::Down
            || keyval == gdk4::Key::Up
        {
            let backward =
                shift || keyval == gdk4::Key::ISO_Left_Tab || keyval == gdk4::Key::Up;
            step_dynamic_focus_ring(&win_ref, &card_ref, if backward { -1 } else { 1 });
            return glib::Propagation::Stop;
        }

        if keyval == gdk4::Key::Left || keyval == gdk4::Key::Right {
            let delta = if keyval == gdk4::Key::Right { 5 } else { -5 };
            if let Some(focused) = GtkWindowExt::focus(&win_ref) {
                if let Some(vs) = vs_weak.upgrade()
                    && (focused == vs || focused.is_ancestor(&vs) || vs.is_ancestor(&focused))
                {
                    let _ = ui_tx.send(UiEvent::StepVolume(delta));
                    return glib::Propagation::Stop;
                }
                if let Some(bs) = bs_weak.upgrade()
                    && (focused == bs || focused.is_ancestor(&bs) || bs.is_ancestor(&focused))
                {
                    if bs.is_sensitive() {
                        let _ = ui_tx.send(UiEvent::StepBrightness(bs_key.get(), delta));
                    }
                    return glib::Propagation::Stop;
                }
                if focused.downcast_ref::<gtk4::Scale>().is_some()
                    || focused.ancestor(gtk4::Scale::static_type()).is_some()
                {
                    return glib::Propagation::Proceed;
                }
            }
            let step = if delta > 0 { 1 } else { -1 };
            if !try_step_horizontal_row(&win_ref, &horizontal_row_weaks, step as isize) {
                step_dynamic_focus_ring(&win_ref, &card_ref, step);
            }
            return glib::Propagation::Stop;
        }

        glib::Propagation::Proceed
    });
    window.add_controller(key_ctrl);
}

fn collect_focusable_widgets(node: &gtk4::Widget, out: &mut Vec<gtk4::Widget>) {
    if !node.is_visible() || !node.is_sensitive() || !node.is_mapped() {
        return;
    }
    if let Some(rev) = node.downcast_ref::<gtk4::Revealer>()
        && !rev.reveals_child()
    {
        return;
    }
    if node.is_focusable() {
        out.push(node.clone());
        return;
    }
    let mut child = node.first_child();
    while let Some(c) = child {
        collect_focusable_widgets(&c, out);
        child = c.next_sibling();
    }
}

pub(super) fn step_ring_index(cur_pos: Option<usize>, len: usize, delta: isize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    Some(match cur_pos {
        Some(i) => (i as isize + delta).rem_euclid(len as isize) as usize,
        None => 0,
    })
}

fn try_step_horizontal_row(
    window: &gtk4::ApplicationWindow,
    rows: &[Vec<glib::WeakRef<gtk4::Widget>>],
    delta: isize,
) -> bool {
    let Some(cur) = GtkWindowExt::focus(window) else {
        return false;
    };
    for row in rows {
        let active: Vec<gtk4::Widget> = row
            .iter()
            .filter_map(|w| w.upgrade())
            .filter(|w| w.is_visible() && w.is_sensitive() && w.is_mapped() && w.is_focusable())
            .collect();
        if let Some(pos) = active
            .iter()
            .position(|w| *w == cur || cur.is_ancestor(w) || w.is_ancestor(&cur))
            && let Some(next_idx) = step_ring_index(Some(pos), active.len(), delta)
        {
            let _ = active[next_idx].grab_focus();
            return true;
        }
    }
    false
}

fn step_dynamic_focus_ring(window: &gtk4::ApplicationWindow, root: &gtk4::Box, delta: i32) {
    let mut visible: Vec<gtk4::Widget> = Vec::with_capacity(32);
    collect_focusable_widgets(root.upcast_ref(), &mut visible);
    if visible.is_empty() {
        return;
    }
    let cur_pos = GtkWindowExt::focus(window).and_then(|cur| {
        visible
            .iter()
            .position(|w| *w == cur || cur.is_ancestor(w) || w.is_ancestor(&cur))
    });
    if let Some(next_idx) = step_ring_index(cur_pos, visible.len(), delta as isize) {
        let _ = visible[next_idx].grab_focus();
    }
}
