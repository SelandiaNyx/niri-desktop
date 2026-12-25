//! Row 1 of the Dynamic Island: album art thumbnail, track metadata labels, status dot,
//! close button, and multi-player switcher chip.
//!
//! - **Does NOT own**: scrubber state, transport buttons, or D-Bus album art decoding.
//! - **Safety**: player metadata labels carry `.nd-user-content` to exempt external titles/player
//!   names from single-language copy purity audits; callbacks capture only `Rc` state and `ui_tx`.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{ShellSurface, SurfaceAction, UiLocale};
use niridesk_sys::dbus_services::cycle_mpris_player_bus;
use tokio::sync::mpsc::UnboundedSender;

use super::state::IslandUiState;
use crate::state::UiEvent;
use crate::surfaces::dynamic_island::types::ISLAND_ART_SIZE_PX;
use crate::surfaces::resolve_first_available_icon;

/// Constructed Row 1 widgets mounted into the Dynamic Island card and stored on the surface.
pub(super) struct HeaderWidgets {
    pub(super) row: gtk4::Box,
    pub(super) art_image: gtk4::Image,
    pub(super) title_label: gtk4::Label,
    pub(super) subtitle_label: gtk4::Label,
    pub(super) status_dot: gtk4::Box,
    pub(super) status_label: gtk4::Label,
    pub(super) player_name_label: gtk4::Label,
    pub(super) player_switch_btn: gtk4::Button,
    pub(super) player_count_label: gtk4::Label,
    pub(super) close_btn: gtk4::Button,
}

/// Builds the album art + metadata + trailing action column row.
pub(super) fn build_header_row(
    loc: UiLocale,
    state: &IslandUiState,
    ui_tx: &UnboundedSender<UiEvent>,
) -> HeaderWidgets {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    row.set_valign(gtk4::Align::Center);

    let art_image = gtk4::Image::from_icon_name("audio-x-generic-symbolic");
    art_image.add_css_class("nd-island-art");
    art_image.set_pixel_size(ISLAND_ART_SIZE_PX);
    art_image.set_size_request(ISLAND_ART_SIZE_PX, ISLAND_ART_SIZE_PX);
    art_image.set_valign(gtk4::Align::Center);
    art_image.set_overflow(gtk4::Overflow::Hidden);

    let meta_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    meta_col.set_hexpand(true);
    meta_col.set_valign(gtk4::Align::Center);

    let title_label = gtk4::Label::new(Some(tr(loc, "暂无活跃媒体播放", "No Active Media")));
    title_label.add_css_class("nd-island-title");
    title_label.set_halign(gtk4::Align::Start);
    title_label.set_xalign(0.0);
    title_label.set_ellipsize(pango::EllipsizeMode::End);
    title_label.set_single_line_mode(true);
    title_label.set_max_width_chars(24);

    let subtitle_label = gtk4::Label::new(Some(tr(
        loc,
        "启动播放器后可在此直接控制进度与切歌",
        "Start a player to control playback & progress",
    )));
    subtitle_label.add_css_class("nd-caption");
    subtitle_label.set_halign(gtk4::Align::Start);
    subtitle_label.set_xalign(0.0);
    subtitle_label.set_ellipsize(pango::EllipsizeMode::End);
    subtitle_label.set_single_line_mode(true);
    subtitle_label.set_max_width_chars(28);

    let status_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 5);
    status_row.set_valign(gtk4::Align::Center);
    let status_dot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    status_dot.add_css_class("nd-island-status-dot");
    status_dot.set_valign(gtk4::Align::Center);
    let status_label = gtk4::Label::new(Some(tr(loc, "空闲", "Idle")));
    status_label.add_css_class("nd-caption");
    status_label.set_single_line_mode(true);
    let player_name_label = gtk4::Label::new(None);
    player_name_label.add_css_class("nd-caption");
    player_name_label.add_css_class("nd-user-content");
    player_name_label.set_ellipsize(pango::EllipsizeMode::End);
    player_name_label.set_single_line_mode(true);
    player_name_label.set_max_width_chars(16);
    player_name_label.set_visible(false);
    status_row.append(&status_dot);
    status_row.append(&status_label);
    status_row.append(&player_name_label);

    meta_col.append(&title_label);
    meta_col.append(&subtitle_label);
    meta_col.append(&status_row);

    let trailing_col = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    trailing_col.set_valign(gtk4::Align::Start);
    trailing_col.set_halign(gtk4::Align::End);

    let close_btn = gtk4::Button::from_icon_name("window-close-symbolic");
    close_btn.add_css_class("nd-icon-btn");
    close_btn.set_halign(gtk4::Align::End);
    close_btn.set_cursor_from_name(Some("pointer"));
    {
        let tx = ui_tx.clone();
        close_btn.connect_clicked(move |_| {
            let _ = tx.send(UiEvent::Surface {
                surface: ShellSurface::DynamicIsland,
                action: SurfaceAction::Close,
            });
        });
    }

    let player_switch_btn = gtk4::Button::new();
    player_switch_btn.add_css_class("nd-chip");
    player_switch_btn.set_halign(gtk4::Align::End);
    player_switch_btn.set_cursor_from_name(Some("pointer"));
    player_switch_btn.set_visible(false);
    let switch_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 3);
    let switch_icon = gtk4::Image::from_icon_name(resolve_first_available_icon(&[
        "media-playlist-shuffle-symbolic",
        "object-flip-horizontal-symbolic",
    ]));
    switch_icon.set_pixel_size(11);
    let player_count_label = gtk4::Label::new(Some("1/2"));
    player_count_label.add_css_class("nd-caption");
    player_count_label.add_css_class("nd-tabular");
    switch_box.append(&switch_icon);
    switch_box.append(&player_count_label);
    player_switch_btn.set_child(Some(&switch_box));
    {
        let tx = ui_tx.clone();
        let players_ref = Rc::clone(&state.mpris_players);
        let sel_ref = Rc::clone(&state.selected_bus);
        let active_ref = Rc::clone(&state.active_bus);
        player_switch_btn.connect_clicked(move |_| {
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
    }

    trailing_col.append(&close_btn);
    trailing_col.append(&player_switch_btn);

    row.append(&art_image);
    row.append(&meta_col);
    row.append(&trailing_col);

    HeaderWidgets {
        row,
        art_image,
        title_label,
        subtitle_label,
        status_dot,
        status_label,
        player_name_label,
        player_switch_btn,
        player_count_label,
        close_btn,
    }
}
