//! Row 3 of the Dynamic Island: state-adaptive transport controls (`±15s` seek while playing,
//! `Previous / Next` while paused or stopped) and shared click/keyboard dispatch closures.
//!
//! - **Does NOT own**: icon/label swapping on status changes (`runtime_sync`) or keyboard bindings
//!   (`controllers`).
//! - **Cycle safety**: side dispatch closures hold `WeakRef`s to `seek_scale` and `elapsed_label`
//!   so button and window key-controller handlers never create widget reference cycles.

use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk4::prelude::*;
use niridesk_ipc::MediaCommand;
use niridesk_sys::dbus_services::clamp_mpris_seek_position_us;
use tokio::sync::mpsc::UnboundedSender;

use super::state::IslandUiState;
use crate::state::UiEvent;
use crate::surfaces::dynamic_island::types::{IslandSideAction, resolve_island_side_actions};
use crate::surfaces::mpris_shared::format_mpris_time_us;

/// Shared zero-argument action callback invoked by both transport buttons and keyboard shortcuts.
pub(super) type TransportAction = Rc<dyn Fn()>;

/// Constructed Row 3 widgets and reusable dispatch closures for keyboard wiring.
pub(super) struct TransportWidgets {
    pub(super) transport_row: gtk4::Box,
    pub(super) left_btn: gtk4::Button,
    pub(super) left_icon: gtk4::Image,
    pub(super) left_seek_label: gtk4::Label,
    pub(super) play_btn: gtk4::Button,
    pub(super) play_icon: gtk4::Image,
    pub(super) right_btn: gtk4::Button,
    pub(super) right_icon: gtk4::Image,
    pub(super) right_seek_label: gtk4::Label,
    pub(super) dispatch_left: TransportAction,
    pub(super) dispatch_play_pause: TransportAction,
    pub(super) dispatch_right: TransportAction,
}

/// Estimates the optimistic playback position after applying a relative seek offset so rapid
/// `±15s` taps update the scrubber immediately without waiting for an MPRIS round-trip.
pub(super) fn compute_optimistic_seek_us(
    base_pos_us: i64,
    elapsed_since: Option<Duration>,
    offset_us: i64,
    length_us: Option<i64>,
) -> i64 {
    let elapsed_us =
        elapsed_since.map_or(0_i64, |d| i64::try_from(d.as_micros()).unwrap_or(i64::MAX));
    let cur_est = base_pos_us.saturating_add(elapsed_us);
    clamp_mpris_seek_position_us(cur_est.saturating_add(offset_us), length_us)
}

/// Builds the Left / PlayPause / Right transport buttons and wires shared dispatch closures.
pub(super) fn build_transport_section(
    state: &IslandUiState,
    seek_scale: &gtk4::Scale,
    elapsed_label: &gtk4::Label,
    ui_tx: &UnboundedSender<UiEvent>,
) -> TransportWidgets {
    // Playing:        [ ⏪ -15s ]   [ ⏸ ]   [ +15s ⏩ ]
    // Paused/Stopped: [ ⏮ ]         [ ▶ ]   [ ⏭ ]
    let transport_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 14);
    transport_row.set_halign(gtk4::Align::Center);
    transport_row.set_valign(gtk4::Align::Center);

    let left_btn = gtk4::Button::new();
    left_btn.add_css_class("nd-island-transport-btn");
    left_btn.set_cursor_from_name(Some("pointer"));
    let left_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    left_box.set_halign(gtk4::Align::Center);
    let left_icon = gtk4::Image::from_icon_name("media-skip-backward-symbolic");
    left_icon.set_pixel_size(16);
    let left_seek_label = gtk4::Label::new(Some("-15s"));
    left_seek_label.add_css_class("nd-island-seek-lbl");
    left_seek_label.add_css_class("nd-tabular");
    left_seek_label.set_visible(false);
    left_box.append(&left_icon);
    left_box.append(&left_seek_label);
    left_btn.set_child(Some(&left_box));

    let play_btn = gtk4::Button::new();
    play_btn.add_css_class("nd-island-play-btn");
    play_btn.set_cursor_from_name(Some("pointer"));
    let play_icon = gtk4::Image::from_icon_name("media-playback-start-symbolic");
    play_icon.set_pixel_size(18);
    play_btn.set_child(Some(&play_icon));

    let right_btn = gtk4::Button::new();
    right_btn.add_css_class("nd-island-transport-btn");
    right_btn.set_cursor_from_name(Some("pointer"));
    let right_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    right_box.set_halign(gtk4::Align::Center);
    let right_seek_label = gtk4::Label::new(Some("+15s"));
    right_seek_label.add_css_class("nd-island-seek-lbl");
    right_seek_label.add_css_class("nd-tabular");
    right_seek_label.set_visible(false);
    let right_icon = gtk4::Image::from_icon_name("media-skip-forward-symbolic");
    right_icon.set_pixel_size(16);
    right_box.append(&right_seek_label);
    right_box.append(&right_icon);
    right_btn.set_child(Some(&right_box));

    transport_row.append(&left_btn);
    transport_row.append(&play_btn);
    transport_row.append(&right_btn);

    let dispatch_play_pause = build_play_pause_dispatch(state, ui_tx);
    let dispatch_left = build_side_dispatch(false, state, seek_scale, elapsed_label, ui_tx);
    let dispatch_right = build_side_dispatch(true, state, seek_scale, elapsed_label, ui_tx);

    {
        let cb = Rc::clone(&dispatch_left);
        left_btn.connect_clicked(move |_| cb());
    }
    {
        let cb = Rc::clone(&dispatch_play_pause);
        play_btn.connect_clicked(move |_| cb());
    }
    {
        let cb = Rc::clone(&dispatch_right);
        right_btn.connect_clicked(move |_| cb());
    }

    TransportWidgets {
        transport_row,
        left_btn,
        left_icon,
        left_seek_label,
        play_btn,
        play_icon,
        right_btn,
        right_icon,
        right_seek_label,
        dispatch_left,
        dispatch_play_pause,
        dispatch_right,
    }
}

fn build_play_pause_dispatch(
    state: &IslandUiState,
    ui_tx: &UnboundedSender<UiEvent>,
) -> TransportAction {
    let tx = ui_tx.clone();
    let sel = Rc::clone(&state.selected_bus);
    let active = Rc::clone(&state.active_bus);
    let has_tr = Rc::clone(&state.has_track);
    Rc::new(move || {
        if !has_tr.get() {
            return;
        }
        let target = sel.borrow().clone().or_else(|| active.borrow().clone());
        if let Some(bus_name) = target {
            let _ = tx.send(UiEvent::MprisPlayerControl {
                bus_name,
                command: MediaCommand::PlayPause,
            });
        } else {
            let _ = tx.send(UiEvent::MediaControl(MediaCommand::PlayPause));
        }
    })
}

fn build_side_dispatch(
    is_right: bool,
    state: &IslandUiState,
    seek_scale: &gtk4::Scale,
    elapsed_label: &gtk4::Label,
    ui_tx: &UnboundedSender<UiEvent>,
) -> TransportAction {
    let tx = ui_tx.clone();
    let sel = Rc::clone(&state.selected_bus);
    let active = Rc::clone(&state.active_bus);
    let playing = Rc::clone(&state.active_playing);
    let has_tr = Rc::clone(&state.has_track);
    let pos_ref = Rc::clone(&state.base_pos_us);
    let at_ref = Rc::clone(&state.base_pos_at);
    let len_ref = Rc::clone(&state.active_length_us);
    let sup_ref = Rc::clone(&state.suppress_seek_signals);
    let sc_weak = seek_scale.downgrade();
    let el_lbl_weak = elapsed_label.downgrade();

    Rc::new(move || {
        if !has_tr.get() {
            return;
        }
        let (left_act, right_act) = resolve_island_side_actions(playing.get());
        let action = if is_right { right_act } else { left_act };
        let target = sel.borrow().clone().or_else(|| active.borrow().clone());
        match action {
            IslandSideAction::SeekRelativeUs(offset_us) => {
                let elapsed_since = at_ref.borrow().map(|t| t.elapsed());
                let next_us = compute_optimistic_seek_us(
                    pos_ref.get(),
                    elapsed_since,
                    offset_us,
                    len_ref.get(),
                );
                pos_ref.set(next_us);
                *at_ref.borrow_mut() = Some(Instant::now());
                if len_ref.get().is_some_and(|l| l > 0) {
                    sup_ref.set(true);
                    if let Some(sc) = sc_weak.upgrade() {
                        sc.set_value((next_us as f64) / 1_000_000.0);
                    }
                    if let Some(el_lbl) = el_lbl_weak.upgrade() {
                        el_lbl.set_text(&format_mpris_time_us(next_us));
                    }
                    sup_ref.set(false);
                }
                let _ = tx.send(UiEvent::MprisSeekRelative {
                    bus_name: target,
                    offset_us,
                });
            }
            IslandSideAction::TrackStep(cmd) => {
                if let Some(bus_name) = target {
                    let _ = tx.send(UiEvent::MprisPlayerControl {
                        bus_name,
                        command: cmd,
                    });
                } else {
                    let _ = tx.send(UiEvent::MediaControl(cmd));
                }
            }
        }
    })
}
