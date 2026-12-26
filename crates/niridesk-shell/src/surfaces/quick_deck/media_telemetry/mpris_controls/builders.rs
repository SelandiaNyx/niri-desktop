//! Widget builder for the MPRIS card 2.0 (art, metadata, transport, multi-player switcher, and
//! debounced seek scrubber).
//!
//! ## What This Module Owns
//! - [`MprisCardParts`] and [`build_mpris_card`] for MPRIS controls, switcher pill, and scrubber.
//! - [`seek_scale_secs_to_us`] pure conversion/clamping helper for the `90 ms` debounced scrubber.
//! - `glib::WeakRef` downgrading inside seek label updates so delayed callbacks never pin widgets.
//!
//! ## What This Module Does NOT Own
//! - Hardware telemetry card & waveforms (`telemetry_card.rs`).
//! - Window lifecycle hooks, `1 Hz` playback tick, or off-thread album art decoding (`lifecycle.rs`).
//! - Card state sync or telemetry formatting (`telemetry_and_sync.rs`).

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk4::prelude::*;
use niridesk_ipc::MediaCommand;
use niridesk_sys::dbus_services::{clamp_mpris_seek_position_us, cycle_mpris_player_bus};
use tokio::sync::mpsc::UnboundedSender;

use super::super::format_mpris_elapsed_total;
use super::{FALLBACK_ART_ICON, MprisControlState, SEEK_DEBOUNCE_MS};
use crate::state::UiEvent;
use crate::surfaces::mpris_shared::ALBUM_ART_SIZE_PX;

/// Built GTK widgets for the MPRIS media player card 2.0.
pub(super) struct MprisCardParts {
    pub card: gtk4::Box,
    pub art_image: gtk4::Image,
    pub title: gtk4::Label,
    pub artist: gtk4::Label,
    pub prev_btn: gtk4::Button,
    pub play_btn: gtk4::Button,
    pub next_btn: gtk4::Button,
    pub player_row: gtk4::Box,
    pub player_btn: gtk4::Button,
    pub player_lbl: gtk4::Label,
    pub player_count_lbl: gtk4::Label,
    pub scrubber_row: gtk4::Box,
    pub seek_scale: gtk4::Scale,
    pub time_lbl: gtk4::Label,
}

/// Convert a scrubber value in seconds into a clamped MPRIS position in microseconds.
///
/// Non-finite values and non-positive track lengths safely resolve to `0`.
pub(super) fn seek_scale_secs_to_us(scale_value_secs: f64, length_us: i64) -> i64 {
    if !scale_value_secs.is_finite() || length_us <= 0 {
        return 0;
    }
    let raw = (scale_value_secs * 1_000_000.0).round() as i64;
    clamp_mpris_seek_position_us(raw, Some(length_us))
}

fn wire_transport_click(
    btn: &gtk4::Button,
    cmd: MediaCommand,
    ui_tx: &UnboundedSender<UiEvent>,
    selected_bus: &Rc<RefCell<Option<String>>>,
) {
    let tx = ui_tx.clone();
    let sel = Rc::clone(selected_bus);
    btn.connect_clicked(move |_| {
        if let Some(bus) = sel.borrow().clone() {
            let _ = tx.send(UiEvent::MprisPlayerControl {
                bus_name: bus,
                command: cmd,
            });
        } else {
            let _ = tx.send(UiEvent::MediaControl(cmd));
        }
    });
}

fn build_player_switcher(
    ui_tx: &UnboundedSender<UiEvent>,
    state: &MprisControlState,
) -> (gtk4::Box, gtk4::Button, gtk4::Label, gtk4::Label) {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    row.set_visible(false);

    let btn = gtk4::Button::new();
    btn.add_css_class("nd-chip");
    btn.set_cursor_from_name(Some("pointer"));

    let btn_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    let icon = gtk4::Image::from_icon_name("media-playlist-shuffle-symbolic");
    icon.set_pixel_size(12);

    let name_lbl = gtk4::Label::new(None);
    name_lbl.add_css_class("nd-user-content");
    name_lbl.set_ellipsize(pango::EllipsizeMode::End);
    name_lbl.set_max_width_chars(20);

    let count_lbl = gtk4::Label::new(None);
    count_lbl.add_css_class("nd-caption");
    count_lbl.add_css_class("nd-tabular");

    btn_box.append(&icon);
    btn_box.append(&name_lbl);
    btn_box.append(&count_lbl);
    btn.set_child(Some(&btn_box));

    let tx = ui_tx.clone();
    let players_ref = Rc::clone(&state.mpris_players);
    let sel_ref = Rc::clone(&state.selected_bus);
    let active_ref = Rc::clone(&state.active_bus);
    btn.connect_clicked(move |_| {
        let list = players_ref.borrow();
        let current = sel_ref
            .borrow()
            .clone()
            .or_else(|| active_ref.borrow().clone());
        if let Some(next_bus) = cycle_mpris_player_bus(&list, current.as_deref(), 1) {
            *sel_ref.borrow_mut() = Some(next_bus.clone());
            let _ = tx.send(UiEvent::SelectMprisPlayer(next_bus));
        }
    });

    row.append(&btn);
    (row, btn, name_lbl, count_lbl)
}

fn build_scrubber_row(
    ui_tx: &UnboundedSender<UiEvent>,
    state: &MprisControlState,
) -> (gtk4::Box, gtk4::Scale, gtk4::Label) {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    row.set_visible(false);

    let scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 0.0, 1.0, 1.0);
    scale.add_css_class("nd-tactile-slider");
    scale.set_draw_value(false);
    scale.set_hexpand(true);
    scale.set_cursor_from_name(Some("pointer"));

    let time_lbl = gtk4::Label::new(Some("00:00 / 00:00"));
    time_lbl.add_css_class("nd-caption");
    time_lbl.add_css_class("nd-tabular");

    let tx = ui_tx.clone();
    let sup = Rc::clone(&state.suppress_seek_signals);
    let deb = Rc::clone(&state.seek_debounce_id);
    let len_ref = Rc::clone(&state.active_length_us);
    let pos_ref = Rc::clone(&state.base_pos_us);
    let at_ref = Rc::clone(&state.base_pos_at);
    let bus_ref = Rc::clone(&state.active_bus);
    let time_lbl_weak = time_lbl.downgrade();

    scale.connect_value_changed(move |sc| {
        if sup.get() {
            return;
        }
        let Some(len_us) = len_ref.get().filter(|&l| l > 0) else {
            return;
        };
        let target_us = seek_scale_secs_to_us(sc.value(), len_us);
        pos_ref.set(target_us);
        *at_ref.borrow_mut() = Some(Instant::now());
        if let Some(lbl) = time_lbl_weak.upgrade() {
            lbl.set_text(&format_mpris_elapsed_total(target_us, Some(len_us)));
        }

        // Cancel any pending debounce timer so rapid drags coalesce into one D-Bus Seek call.
        if let Some(prev) = deb.borrow_mut().take() {
            prev.remove();
        }
        let tx_d = tx.clone();
        let bus_d = bus_ref.borrow().clone();
        let deb_clear = Rc::downgrade(&deb);
        let src =
            glib::timeout_add_local_once(Duration::from_millis(SEEK_DEBOUNCE_MS), move || {
                let Some(d) = deb_clear.upgrade() else {
                    return;
                };
                if let Ok(mut slot) = d.try_borrow_mut() {
                    slot.take();
                }
                let _ = tx_d.send(UiEvent::MprisSeek {
                    bus_name: bus_d,
                    position_us: target_us,
                });
            });
        *deb.borrow_mut() = Some(src);
    });

    row.append(&scale);
    row.append(&time_lbl);
    (row, scale, time_lbl)
}

/// Build the MPRIS media player card 2.0 (art + metadata + transport + switcher + scrubber).
pub(super) fn build_mpris_card(
    gap: i32,
    ui_tx: &UnboundedSender<UiEvent>,
    state: &MprisControlState,
) -> MprisCardParts {
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    card.add_css_class("nd-bento-card");

    let top_row = gtk4::Box::new(gtk4::Orientation::Horizontal, gap.min(10));
    let art_image = gtk4::Image::from_icon_name(FALLBACK_ART_ICON);
    art_image.set_pixel_size(ALBUM_ART_SIZE_PX);
    art_image.set_size_request(ALBUM_ART_SIZE_PX, ALBUM_ART_SIZE_PX);
    art_image.set_valign(gtk4::Align::Center);
    art_image.set_overflow(gtk4::Overflow::Hidden);

    let meta_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    meta_col.set_hexpand(true);
    meta_col.set_valign(gtk4::Align::Center);
    let title = gtk4::Label::new(None);
    title.set_halign(gtk4::Align::Start);
    title.set_ellipsize(pango::EllipsizeMode::End);
    let artist = gtk4::Label::new(None);
    artist.add_css_class("nd-caption");
    artist.set_halign(gtk4::Align::Start);
    artist.set_ellipsize(pango::EllipsizeMode::End);
    meta_col.append(&title);
    meta_col.append(&artist);

    let prev_btn = gtk4::Button::from_icon_name("media-skip-backward-symbolic");
    prev_btn.add_css_class("nd-icon-btn");
    prev_btn.set_valign(gtk4::Align::Center);
    prev_btn.set_cursor_from_name(Some("pointer"));
    wire_transport_click(&prev_btn, MediaCommand::Previous, ui_tx, &state.selected_bus);

    let play_btn = gtk4::Button::from_icon_name("media-playback-start-symbolic");
    play_btn.add_css_class("nd-action-btn");
    play_btn.set_valign(gtk4::Align::Center);
    play_btn.set_cursor_from_name(Some("pointer"));
    wire_transport_click(&play_btn, MediaCommand::PlayPause, ui_tx, &state.selected_bus);

    let next_btn = gtk4::Button::from_icon_name("media-skip-forward-symbolic");
    next_btn.add_css_class("nd-icon-btn");
    next_btn.set_valign(gtk4::Align::Center);
    next_btn.set_cursor_from_name(Some("pointer"));
    wire_transport_click(&next_btn, MediaCommand::Next, ui_tx, &state.selected_bus);

    top_row.append(&art_image);
    top_row.append(&meta_col);
    top_row.append(&prev_btn);
    top_row.append(&play_btn);
    top_row.append(&next_btn);
    card.append(&top_row);

    let (player_row, player_btn, player_lbl, player_count_lbl) =
        build_player_switcher(ui_tx, state);
    card.append(&player_row);

    let (scrubber_row, seek_scale, time_lbl) = build_scrubber_row(ui_tx, state);
    card.append(&scrubber_row);

    MprisCardParts {
        card,
        art_image,
        title,
        artist,
        prev_btn,
        play_btn,
        next_btn,
        player_row,
        player_btn,
        player_lbl,
        player_count_lbl,
        scrubber_row,
        seek_scale,
        time_lbl,
    }
}
