//! Surface 8: Expandable `Dynamic Island` Media Overlay (`namespace = "niridesk-island"`,
//! `Layer::Overlay`, center-anchored beside the active `DockEdge`).
//!
//! ## What This Module Owns
//! - Phone-like expandable MPRIS media capsule triggered by clicking or hovering/focusing the
//!   center media pill on either `niridesk-stage --role full` or GTK4 fallback `Spatial Rail`
//!   (plus `Mod+M` / `niridesk-ctl island`).
//! - State-adaptive 3-button transport bar matching playback state:
//!   - While **Playing** (`MprisPlaybackStatus::Playing`):
//!     `[ Rewind -15s ]  [ Pause ]  [ Forward +15s ]`
//!   - While **Paused / Stopped** (including right after a track finishes):
//!     `[ Previous Track ]  [ Play ]  [ Next Track ]`
//! - Interactive playback progress slider (`gtk4::Scale`) with live `1 Hz` local interpolation
//!   running strictly while mapped and playing (`0%` CPU when collapsed, paused, or stopped),
//!   tabular `MM:SS` elapsed / total timestamps, and `90ms`-debounced MPRIS `SetPosition` seeking.
//! - Bounded `52×52` CPU `gdk4::MemoryTexture` album art (`LRU(4)`, cleared on `unrealize`) and
//!   multi-player switcher pill when `> 1` eligible MPRIS players exist.
//! - Hover-focus + click-toggle interaction helper (`IslandInteractionMode`) and full keyboard
//!   navigation (`Space` Play/Pause, `Left`/`Right` matching the active flanking controls, `Tab`,
//!   `Esc` collapse, plus click-outside focus-loss auto-collapse).
//!
//! ## What This Module Does NOT Own
//! - D-Bus MPRIS method invocation (`niridesk-sys`) or daemon-level hover debounce timers
//!   (`daemon/ui_events.rs` + `daemon/surfaces_lifecycle.rs`).
//!
//! ## Safety & Degradation Boundaries
//! - Uses `exclusive_zone = 0` so expanding/collapsing never reflows tiled Niri windows.
//! - Hover expansion uses `KeyboardMode::OnDemand` (zero focus stealing); explicit click / `Mod+M`
//!   uses `KeyboardMode::Exclusive` so `Space` / `←` / `→` / `Esc` respond immediately.
//! - Degrades cleanly when zero MPRIS players exist or when a stream has unknown duration.

#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk4::prelude::*;
use gtk4_layer_shell::{KeyboardMode, Layer};
use niridesk_design::tr;
use niridesk_ipc::{MediaCommand, ShellSurface, SurfaceAction, UiLocale};
use niridesk_sys::dbus_services::{
    clamp_mpris_seek_position_us, cycle_mpris_player_bus, select_mpris_track,
};
use niridesk_sys::{MprisPlaybackStatus, MprisTrackInfo};
use tokio::sync::mpsc::UnboundedSender;

use crate::state::{ShellModel, UiEvent};
use crate::surfaces::mpris_shared::{
    AlbumArtCache, decode_album_art_rgba, format_mpris_time_us, validate_local_art_path,
};
use crate::surfaces::{
    anchor_dynamic_island, animate_revealer_close, animate_revealer_open, init_layer_window,
    install_reliable_focus_grab, resolve_first_available_icon, trigger_reliable_focus_grab,
};

/// Relative seek step (`±15 seconds`) used for Rewind / Fast-Forward while media is playing.
pub const ISLAND_SEEK_STEP_SECS: i64 = 15;
pub const ISLAND_SEEK_STEP_US: i64 = ISLAND_SEEK_STEP_SECS * 1_000_000;

const ISLAND_ART_SIZE_PX: i32 = 52;
const ISLAND_WIDTH_PX: i32 = 368;

/// Adaptive action bound to the left & right transport buttons depending on playback status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IslandSideAction {
    /// Active while `MprisPlaybackStatus::Playing`: rewind / fast-forward by `±15s`.
    SeekRelativeUs(i64),
    /// Active while `MprisPlaybackStatus::Paused` or `Stopped`: switch Previous / Next track.
    TrackStep(MediaCommand),
}

/// Pure resolver mapping current playback status onto the flanking `(left, right)` transport actions.
///
/// - **Playing**: `(Rewind -15s, Forward +15s)`
/// - **Paused / Stopped**: `(Previous, Next)`
pub const fn resolve_island_side_actions(
    playing: bool,
) -> (IslandSideAction, IslandSideAction) {
    if playing {
        (
            IslandSideAction::SeekRelativeUs(-ISLAND_SEEK_STEP_US),
            IslandSideAction::SeekRelativeUs(ISLAND_SEEK_STEP_US),
        )
    } else {
        (
            IslandSideAction::TrackStep(MediaCommand::Previous),
            IslandSideAction::TrackStep(MediaCommand::Next),
        )
    }
}

/// How the Dynamic Island was expanded (governs hover auto-collapse vs pinned click focus).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IslandOpenTrigger {
    /// Expanded by hovering/focusing the collapsed rail media pill (auto-collapses on pointer leave).
    Hover,
    /// Expanded explicitly by clicking the pill or pressing `Mod+M` (pinned until click-outside / Esc / re-click).
    PinnedClick,
}

/// Click-on-rail-pill resolution against current open state & trigger age so a click immediately
/// after hover-expand promotes to `PinnedClick` instead of slamming shut in the user's face.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IslandPillClickOutcome {
    OpenPinned,
    PromoteHoverToPinned,
    Close,
}

/// Minimum age (`ms`) a hover-expanded island must stay open before clicking the rail pill closes
/// it rather than promoting it to pinned interactive mode.
pub const HOVER_CLICK_PROMOTE_WINDOW_MS: u64 = 550;

pub const fn resolve_rail_pill_click(
    is_open: bool,
    trigger: Option<IslandOpenTrigger>,
    opened_elapsed_ms: u64,
) -> IslandPillClickOutcome {
    if !is_open {
        return IslandPillClickOutcome::OpenPinned;
    }
    match trigger {
        Some(IslandOpenTrigger::Hover) if opened_elapsed_ms < HOVER_CLICK_PROMOTE_WINDOW_MS => {
            IslandPillClickOutcome::PromoteHoverToPinned
        }
        _ => IslandPillClickOutcome::Close,
    }
}

/// Expandable Dynamic Island media overlay (`niridesk-island`).
pub struct DynamicIslandSurface {
    pub window: gtk4::ApplicationWindow,
    revealer: gtk4::Revealer,
    anim_gen: Rc<Cell<u64>>,
    art_image: gtk4::Image,
    title_label: gtk4::Label,
    subtitle_label: gtk4::Label,
    status_dot: gtk4::Box,
    status_label: gtk4::Label,
    player_name_label: gtk4::Label,
    player_switch_btn: gtk4::Button,
    player_count_label: gtk4::Label,
    close_btn: gtk4::Button,
    scrubber_box: gtk4::Box,
    seek_scale: gtk4::Scale,
    elapsed_label: gtk4::Label,
    total_label: gtk4::Label,
    left_btn: gtk4::Button,
    left_icon: gtk4::Image,
    left_seek_label: gtk4::Label,
    play_btn: gtk4::Button,
    play_icon: gtk4::Image,
    right_btn: gtk4::Button,
    right_icon: gtk4::Image,
    right_seek_label: gtk4::Label,
    mpris_players: Rc<RefCell<Vec<MprisTrackInfo>>>,
    selected_bus: Rc<RefCell<Option<String>>>,
    active_bus: Rc<RefCell<Option<String>>>,
    art_cache: Rc<RefCell<AlbumArtCache>>,
    art_url_loaded: Rc<RefCell<Option<String>>>,
    art_gen: Rc<Cell<u64>>,
    base_pos_us: Rc<Cell<i64>>,
    base_pos_at: Rc<RefCell<Option<Instant>>>,
    active_length_us: Rc<Cell<Option<i64>>>,
    active_playing: Rc<Cell<bool>>,
    has_track: Rc<Cell<bool>>,
    is_mapped: Rc<Cell<bool>>,
    pointer_inside: Rc<Cell<bool>>,
    is_scrubbing: Rc<Cell<bool>>,
    had_active_focus: Rc<Cell<bool>>,
    suppress_seek_signals: Rc<Cell<bool>>,
    seek_debounce_id: Rc<RefCell<Option<glib::SourceId>>>,
    playback_tick_id: Rc<RefCell<Option<glib::SourceId>>>,
    pending_focus: Rc<Cell<bool>>,
    locale: Rc<Cell<UiLocale>>,
}

impl DynamicIslandSurface {
    pub fn new(
        app: &gtk4::Application,
        model: &ShellModel,
        ui_tx: UnboundedSender<UiEvent>,
    ) -> Self {
        let loc = model.locale();
        let window = gtk4::ApplicationWindow::new(app);
        window.set_title(Some(tr(loc, "NiriDesk 灵动岛", "NiriDesk Dynamic Island")));
        init_layer_window(
            &window,
            "niridesk-island",
            Layer::Overlay,
            KeyboardMode::OnDemand,
        );
        anchor_dynamic_island(&window, model.snapshot.rail_edge);

        let mpris_players: Rc<RefCell<Vec<MprisTrackInfo>>> = Rc::new(RefCell::new(Vec::new()));
        let selected_bus: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let active_bus: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let art_cache = Rc::new(RefCell::new(AlbumArtCache::default()));
        let art_url_loaded = Rc::new(RefCell::new(None));
        let art_gen = Rc::new(Cell::new(0_u64));
        let base_pos_us = Rc::new(Cell::new(0_i64));
        let base_pos_at: Rc<RefCell<Option<Instant>>> = Rc::new(RefCell::new(None));
        let active_length_us = Rc::new(Cell::new(None));
        let active_playing = Rc::new(Cell::new(false));
        let has_track = Rc::new(Cell::new(false));
        let is_mapped = Rc::new(Cell::new(false));
        let pointer_inside = Rc::new(Cell::new(false));
        let is_scrubbing = Rc::new(Cell::new(false));
        let had_active_focus = Rc::new(Cell::new(false));
        let suppress_seek_signals = Rc::new(Cell::new(false));
        let seek_debounce_id: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
        let playback_tick_id: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
        let pending_focus = Rc::new(Cell::new(false));
        let locale = Rc::new(Cell::new(loc));

        let revealer = gtk4::Revealer::new();
        // Crossfade keeps Wayland surface geometry constant so Mesa EGL never reallocates buffers mid-reveal.
        revealer.set_transition_type(gtk4::RevealerTransitionType::Crossfade);
        revealer.set_transition_duration(if model.theme.reduced_motion { 0 } else { 140 });
        revealer.set_reveal_child(true);

        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
        card.add_css_class("nd-dynamic-island");
        card.set_size_request(ISLAND_WIDTH_PX, -1);

        // --- Row 1: Album Art + Track Metadata + Player Switcher / Close ---
        let header_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        header_row.set_valign(gtk4::Align::Center);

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
            let players_ref = Rc::clone(&mpris_players);
            let sel_ref = Rc::clone(&selected_bus);
            let active_ref = Rc::clone(&active_bus);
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

        header_row.append(&art_image);
        header_row.append(&meta_col);
        header_row.append(&trailing_col);
        card.append(&header_row);

        // --- Row 2: Interactive Progress Scrubber & Tabular Elapsed/Total Time ---
        let scrubber_box = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        scrubber_box.set_visible(false);

        let seek_scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 0.0, 1.0, 1.0);
        seek_scale.add_css_class("nd-tactile-slider");
        seek_scale.add_css_class("nd-island-scrubber");
        seek_scale.set_draw_value(false);
        seek_scale.set_hexpand(true);
        seek_scale.set_cursor_from_name(Some("pointer"));

        let time_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let elapsed_label = gtk4::Label::new(Some("00:00"));
        elapsed_label.add_css_class("nd-caption");
        elapsed_label.add_css_class("nd-tabular");
        elapsed_label.set_halign(gtk4::Align::Start);
        elapsed_label.set_hexpand(true);
        let total_label = gtk4::Label::new(Some("00:00"));
        total_label.add_css_class("nd-caption");
        total_label.add_css_class("nd-tabular");
        total_label.set_halign(gtk4::Align::End);
        time_row.append(&elapsed_label);
        time_row.append(&total_label);

        {
            let scrub_ref = Rc::clone(&is_scrubbing);
            let drag = gtk4::GestureClick::new();
            drag.set_propagation_phase(gtk4::PropagationPhase::Capture);
            let scrub_down = Rc::clone(&scrub_ref);
            let tx_pin = ui_tx.clone();
            drag.connect_pressed(move |_, _, _, _| {
                scrub_down.set(true);
                let _ = tx_pin.send(UiEvent::DynamicIslandPromotePin);
            });
            let scrub_up = Rc::clone(&scrub_ref);
            drag.connect_released(move |_, _, _, _| {
                scrub_up.set(false);
            });
            let scrub_cancel = Rc::clone(&scrub_ref);
            drag.connect_stopped(move |_| {
                scrub_cancel.set(false);
            });
            seek_scale.add_controller(drag);
        }

        {
            let tx = ui_tx.clone();
            let sup = Rc::clone(&suppress_seek_signals);
            let deb = Rc::clone(&seek_debounce_id);
            let len_ref = Rc::clone(&active_length_us);
            let pos_ref = Rc::clone(&base_pos_us);
            let at_ref = Rc::clone(&base_pos_at);
            let bus_ref = Rc::clone(&active_bus);
            let elapsed_lbl = elapsed_label.clone();
            seek_scale.connect_value_changed(move |sc| {
                if sup.get() {
                    return;
                }
                let Some(len_us) = len_ref.get().filter(|&l| l > 0) else {
                    return;
                };
                let target_us = clamp_mpris_seek_position_us(
                    (sc.value() * 1_000_000.0).round() as i64,
                    Some(len_us),
                );
                pos_ref.set(target_us);
                *at_ref.borrow_mut() = Some(Instant::now());
                elapsed_lbl.set_text(&format_mpris_time_us(target_us));

                if let Some(prev) = deb.borrow_mut().take() {
                    prev.remove();
                }
                let tx_d = tx.clone();
                let bus_d = bus_ref.borrow().clone();
                let deb_clear = Rc::clone(&deb);
                let src = glib::timeout_add_local_once(Duration::from_millis(90), move || {
                    deb_clear.borrow_mut().take();
                    let _ = tx_d.send(UiEvent::MprisSeek {
                        bus_name: bus_d,
                        position_us: target_us,
                    });
                });
                *deb.borrow_mut() = Some(src);
            });
        }

        scrubber_box.append(&seek_scale);
        scrubber_box.append(&time_row);
        card.append(&scrubber_box);

        // --- Row 3: State-Adaptive Transport Controls ---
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
        card.append(&transport_row);

        // Shared dispatch closures for Left / PlayPause / Right (used by clicks AND keyboard arrows/Space)
        let dispatch_play_pause = {
            let tx = ui_tx.clone();
            let sel = Rc::clone(&selected_bus);
            let active = Rc::clone(&active_bus);
            let has_tr = Rc::clone(&has_track);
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
        };

        let make_side_dispatch = |is_right: bool| {
            let tx = ui_tx.clone();
            let sel = Rc::clone(&selected_bus);
            let active = Rc::clone(&active_bus);
            let playing = Rc::clone(&active_playing);
            let has_tr = Rc::clone(&has_track);
            let pos_ref = Rc::clone(&base_pos_us);
            let at_ref = Rc::clone(&base_pos_at);
            let len_ref = Rc::clone(&active_length_us);
            let sup_ref = Rc::clone(&suppress_seek_signals);
            let sc = seek_scale.clone();
            let el_lbl = elapsed_label.clone();
            Rc::new(move || {
                if !has_tr.get() {
                    return;
                }
                let (left_act, right_act) = resolve_island_side_actions(playing.get());
                let action = if is_right { right_act } else { left_act };
                let target = sel.borrow().clone().or_else(|| active.borrow().clone());
                match action {
                    IslandSideAction::SeekRelativeUs(offset_us) => {
                        // Immediate optimistic scrubber update so rapid ±15s taps feel instant.
                        let elapsed_since = at_ref
                            .borrow()
                            .map_or(0_i64, |t| i64::try_from(t.elapsed().as_micros()).unwrap_or(0));
                        let cur_est = pos_ref.get().saturating_add(elapsed_since);
                        let next_us = clamp_mpris_seek_position_us(
                            cur_est.saturating_add(offset_us),
                            len_ref.get(),
                        );
                        pos_ref.set(next_us);
                        *at_ref.borrow_mut() = Some(Instant::now());
                        if len_ref.get().is_some_and(|l| l > 0) {
                            sup_ref.set(true);
                            sc.set_value((next_us as f64) / 1_000_000.0);
                            el_lbl.set_text(&format_mpris_time_us(next_us));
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
        };

        let dispatch_left = make_side_dispatch(false);
        let dispatch_right = make_side_dispatch(true);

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

        // Hover pointer tracking on the expanded surface (bridges seamlessly with rail hover!)
        {
            let motion = gtk4::EventControllerMotion::new();
            let inside_enter = Rc::clone(&pointer_inside);
            let tx_enter = ui_tx.clone();
            motion.connect_enter(move |_, _, _| {
                inside_enter.set(true);
                let _ = tx_enter.send(UiEvent::DynamicIslandSurfaceHover(true));
            });
            let inside_leave = Rc::clone(&pointer_inside);
            let tx_leave = ui_tx.clone();
            motion.connect_leave(move |_| {
                inside_leave.set(false);
                let _ = tx_leave.send(UiEvent::DynamicIslandSurfaceHover(false));
            });
            card.add_controller(motion);
        }

        // Keyboard controller: Esc collapses, Space toggles play/pause, Left/Right fire current side action
        {
            let key_ctrl = gtk4::EventControllerKey::new();
            key_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
            let tx_key = ui_tx.clone();
            let cb_play = Rc::clone(&dispatch_play_pause);
            let cb_left = Rc::clone(&dispatch_left);
            let cb_right = Rc::clone(&dispatch_right);
            let scale_ref = seek_scale.clone();
            let win_ref = window.clone();
            key_ctrl.connect_key_pressed(move |_, keyval, _, _| {
                if keyval == gdk4::Key::Escape {
                    let _ = tx_key.send(UiEvent::Surface {
                        surface: ShellSurface::DynamicIsland,
                        action: SurfaceAction::Close,
                    });
                    return glib::Propagation::Stop;
                }
                if keyval == gdk4::Key::space {
                    cb_play();
                    return glib::Propagation::Stop;
                }
                if keyval == gdk4::Key::Left || keyval == gdk4::Key::Right {
                    // Preserve native scrubber arrow adjustment if user explicitly focused the slider.
                    let on_slider = GtkWindowExt::focus(&win_ref).is_some_and(|f| {
                        f == scale_ref || f.is_ancestor(&scale_ref) || scale_ref.is_ancestor(&f)
                    });
                    if !on_slider {
                        if keyval == gdk4::Key::Left {
                            cb_left();
                        } else {
                            cb_right();
                        }
                        return glib::Propagation::Stop;
                    }
                }
                glib::Propagation::Proceed
            });
            window.add_controller(key_ctrl);
        }

        // Auto-dismiss when clicking outside onto another window / desktop after receiving focus.
        {
            let had_focus = Rc::clone(&had_active_focus);
            let tx = ui_tx.clone();
            window.connect_is_active_notify(move |win| {
                if !win.is_visible() {
                    had_focus.set(false);
                    return;
                }
                if win.is_active() {
                    had_focus.set(true);
                } else if had_focus.replace(false) {
                    let _ = tx.send(UiEvent::Surface {
                        surface: ShellSurface::DynamicIsland,
                        action: SurfaceAction::Close,
                    });
                }
            });
        }

        revealer.set_child(Some(&card));
        window.set_child(Some(&revealer));
        install_reliable_focus_grab(&window, &play_btn, &pending_focus);

        let surface = Self {
            window,
            revealer,
            anim_gen: Rc::new(Cell::new(0)),
            art_image,
            title_label,
            subtitle_label,
            status_dot,
            status_label,
            player_name_label,
            player_switch_btn,
            player_count_label,
            close_btn,
            scrubber_box,
            seek_scale,
            elapsed_label,
            total_label,
            left_btn,
            left_icon,
            left_seek_label,
            play_btn,
            play_icon,
            right_btn,
            right_icon,
            right_seek_label,
            mpris_players,
            selected_bus,
            active_bus,
            art_cache,
            art_url_loaded,
            art_gen,
            base_pos_us,
            base_pos_at,
            active_length_us,
            active_playing,
            has_track,
            is_mapped,
            pointer_inside,
            is_scrubbing,
            had_active_focus,
            suppress_seek_signals,
            seek_debounce_id,
            playback_tick_id,
            pending_focus,
            locale,
        };
        surface.bind_window_lifecycle(&ui_tx);
        surface.sync_from_model(model);
        surface
    }

    fn bind_window_lifecycle(&self, ui_tx: &UnboundedSender<UiEvent>) {
        {
            let tx_map = ui_tx.clone();
            let mapped = Rc::clone(&self.is_mapped);
            let pos_ref = Rc::clone(&self.base_pos_us);
            let at_ref = Rc::clone(&self.base_pos_at);
            let len_ref = Rc::clone(&self.active_length_us);
            let playing_ref = Rc::clone(&self.active_playing);
            let scrub_ref = Rc::clone(&self.is_scrubbing);
            let sup_ref = Rc::clone(&self.suppress_seek_signals);
            let tick_slot = Rc::clone(&self.playback_tick_id);
            let scale = self.seek_scale.clone();
            let el_lbl = self.elapsed_label.clone();
            self.window.connect_map(move |_| {
                mapped.set(true);
                let _ = tx_map.send(UiEvent::RefreshMprisPlayers);
                if playing_ref.get()
                    && len_ref.get().is_some_and(|l| l > 0)
                    && tick_slot.borrow().is_none()
                {
                    spawn_island_progress_ticker(
                        &pos_ref,
                        &at_ref,
                        &len_ref,
                        &playing_ref,
                        &mapped,
                        &scrub_ref,
                        &sup_ref,
                        &tick_slot,
                        &scale,
                        &el_lbl,
                    );
                }
            });
        }
        {
            let mapped = Rc::clone(&self.is_mapped);
            let inside = Rc::clone(&self.pointer_inside);
            let scrub = Rc::clone(&self.is_scrubbing);
            let had_focus = Rc::clone(&self.had_active_focus);
            let tick_slot = Rc::clone(&self.playback_tick_id);
            let deb_slot = Rc::clone(&self.seek_debounce_id);
            self.window.connect_unmap(move |_| {
                mapped.set(false);
                inside.set(false);
                scrub.set(false);
                had_focus.set(false);
                if let Some(src) = tick_slot.borrow_mut().take() {
                    src.remove();
                }
                if let Some(src) = deb_slot.borrow_mut().take() {
                    src.remove();
                }
            });
        }
        {
            let mapped = Rc::clone(&self.is_mapped);
            let inside = Rc::clone(&self.pointer_inside);
            let scrub = Rc::clone(&self.is_scrubbing);
            let had_focus = Rc::clone(&self.had_active_focus);
            let tick_slot = Rc::clone(&self.playback_tick_id);
            let deb_slot = Rc::clone(&self.seek_debounce_id);
            let art_gen = Rc::clone(&self.art_gen);
            let art_cache = Rc::clone(&self.art_cache);
            let art_url = Rc::clone(&self.art_url_loaded);
            let art_img = self.art_image.clone();
            self.window.connect_unrealize(move |_| {
                mapped.set(false);
                inside.set(false);
                scrub.set(false);
                had_focus.set(false);
                if let Some(src) = tick_slot.borrow_mut().take() {
                    src.remove();
                }
                if let Some(src) = deb_slot.borrow_mut().take() {
                    src.remove();
                }
                art_gen.set(art_gen.get().wrapping_add(1));
                art_cache.borrow_mut().clear();
                art_url.borrow_mut().take();
                art_img.set_icon_name(Some("audio-x-generic-symbolic"));
            });
        }
    }

    pub fn grab_initial_focus(&self) {
        trigger_reliable_focus_grab(&self.play_btn, &self.pending_focus);
    }

    pub fn is_pointer_inside(&self) -> bool {
        self.pointer_inside.get()
    }

    pub fn is_scrubbing(&self) -> bool {
        self.is_scrubbing.get()
    }

    pub fn animate_open(&self, reduced_motion: bool) {
        animate_revealer_open(&self.revealer, 140, reduced_motion, &self.anim_gen);
    }

    pub fn animate_close(&self, reduced_motion: bool) {
        animate_revealer_close(&self.revealer, 120, reduced_motion, &self.anim_gen);
    }

    pub fn update_anchor(&self, model: &ShellModel) {
        self.revealer
            .set_transition_type(gtk4::RevealerTransitionType::Crossfade);
        self.revealer
            .set_transition_duration(if model.theme.reduced_motion { 0 } else { 140 });
        anchor_dynamic_island(&self.window, model.snapshot.rail_edge);
    }

    pub fn update_mpris_players(&self, tracks: Vec<MprisTrackInfo>, model: &ShellModel) {
        *self.mpris_players.borrow_mut() = tracks;
        self.sync_from_model(model);
    }

    pub fn handle_synthetic_key(&self, keyval: u32) -> bool {
        keyval == 0xff1b
    }

    fn stop_playback_timer(&self) {
        if let Some(src) = self.playback_tick_id.borrow_mut().take() {
            src.remove();
        }
    }

    fn sync_playback_timer(&self) {
        let should_run = self.is_mapped.get()
            && self.active_playing.get()
            && self.active_length_us.get().is_some_and(|l| l > 0);
        if !should_run {
            self.stop_playback_timer();
            return;
        }
        if self.playback_tick_id.borrow().is_some() {
            return;
        }
        spawn_island_progress_ticker(
            &self.base_pos_us,
            &self.base_pos_at,
            &self.active_length_us,
            &self.active_playing,
            &self.is_mapped,
            &self.is_scrubbing,
            &self.suppress_seek_signals,
            &self.playback_tick_id,
            &self.seek_scale,
            &self.elapsed_label,
        );
    }

    fn apply_album_art(&self, art_url: Option<&str>) {
        let Some(url) = art_url.filter(|u| !u.trim().is_empty()) else {
            self.art_gen.set(self.art_gen.get().wrapping_add(1));
            self.art_url_loaded.borrow_mut().take();
            self.art_image
                .set_icon_name(Some("audio-x-generic-symbolic"));
            return;
        };
        if self.art_url_loaded.borrow().as_deref() == Some(url) {
            return;
        }
        let Some(path) = validate_local_art_path(url) else {
            self.art_gen.set(self.art_gen.get().wrapping_add(1));
            self.art_url_loaded.borrow_mut().take();
            self.art_image
                .set_icon_name(Some("audio-x-generic-symbolic"));
            return;
        };
        if let Some(cached) = self.art_cache.borrow_mut().get(&path) {
            *self.art_url_loaded.borrow_mut() = Some(url.to_string());
            self.art_image.set_paintable(Some(&cached));
            return;
        }

        let my_gen = self.art_gen.get().wrapping_add(1);
        self.art_gen.set(my_gen);
        *self.art_url_loaded.borrow_mut() = Some(url.to_string());
        self.art_image
            .set_icon_name(Some("audio-x-generic-symbolic"));

        let gen_ref = Rc::clone(&self.art_gen);
        let cache_ref = Rc::clone(&self.art_cache);
        let img_ref = self.art_image.clone();
        let path_for_decode = path.clone();

        glib::MainContext::default().spawn_local(async move {
            let decoded =
                gio::spawn_blocking(move || decode_album_art_rgba(&path_for_decode, ISLAND_ART_SIZE_PX))
                    .await
                    .ok()
                    .flatten();
            if gen_ref.get() != my_gen {
                return;
            }
            if let Some((rgba, w, h)) = decoded {
                let bytes = glib::Bytes::from_owned(rgba);
                let tex = gdk4::MemoryTexture::new(
                    w,
                    h,
                    gdk4::MemoryFormat::R8g8b8a8,
                    &bytes,
                    (w as usize) * 4,
                );
                cache_ref.borrow_mut().insert(path, tex.clone());
                img_ref.set_paintable(Some(&tex));
            }
        });
    }

    /// Synchronize metadata, progress scrubber, album art, and state-adaptive transport controls.
    pub fn sync_from_model(&self, model: &ShellModel) {
        let loc = model.locale();
        self.locale.set(loc);
        self.window
            .set_title(Some(tr(loc, "NiriDesk 灵动岛", "NiriDesk Dynamic Island")));
        set_accessible_tooltip(
            &self.close_btn,
            tr(loc, "收起灵动岛 (Esc)", "Collapse Dynamic Island (Esc)"),
        );
        set_accessible_tooltip(
            &self.player_switch_btn,
            tr(loc, "切换活跃播放器", "Switch Active Player"),
        );
        set_accessible_tooltip(
            &self.seek_scale,
            tr(loc, "拖动或点击调整播放进度", "Drag or click to seek"),
        );

        let players = self.mpris_players.borrow();
        let preferred = self.selected_bus.borrow().clone();
        let resolved_track = if !players.is_empty() {
            select_mpris_track(&players, preferred.as_deref()).cloned()
        } else {
            model.mpris.clone()
        };

        let multi = players.len() > 1;
        self.player_switch_btn.set_visible(multi);
        if multi && let Some(ref active) = resolved_track {
            let idx = players
                .iter()
                .position(|p| p.bus_name == active.bus_name)
                .unwrap_or(0);
            self.player_count_label
                .set_text(&format!("{}/{}", idx + 1, players.len()));
        }

        let has_track = resolved_track.is_some();
        self.has_track.set(has_track);
        self.left_btn.set_sensitive(has_track);
        self.play_btn.set_sensitive(has_track);
        self.right_btn.set_sensitive(has_track);

        if let Some(ref track) = resolved_track {
            *self.active_bus.borrow_mut() = Some(track.bus_name.clone());
            self.title_label.add_css_class("nd-user-content");
            self.subtitle_label.add_css_class("nd-user-content");

            let title_text = if track.title.trim().is_empty() {
                track.player_identity.trim()
            } else {
                track.title.trim()
            };
            self.title_label.set_text(title_text);

            let subtitle_text = match (track.artist.trim(), track.album.trim()) {
                ("", "") => track.player_identity.trim().to_string(),
                (a, "") => a.to_string(),
                ("", alb) => alb.to_string(),
                (a, alb) => format!("{a} · {alb}"),
            };
            self.subtitle_label.set_text(&subtitle_text);

            let playing = track.status == MprisPlaybackStatus::Playing;
            self.active_playing.set(playing);
            if playing {
                self.status_dot.add_css_class("playing");
            } else {
                self.status_dot.remove_css_class("playing");
            }
            let status_txt = match track.status {
                MprisPlaybackStatus::Playing => tr(loc, "正在播放", "Playing"),
                MprisPlaybackStatus::Paused => tr(loc, "已暂停", "Paused"),
                MprisPlaybackStatus::Stopped => tr(loc, "播放已结束", "Finished"),
            };
            self.status_label.set_text(status_txt);
            if !track.player_identity.trim().is_empty() {
                self.player_name_label
                    .set_text(&format!("· {}", track.player_identity.trim()));
                self.player_name_label.set_visible(true);
            } else {
                self.player_name_label.set_visible(false);
            }

            // State-adaptive left/center/right controls:
            //   Playing        -> [ ⏪ -15s ] [ ⏸ ] [ +15s ⏩ ]
            //   Paused/Stopped -> [ ⏮ ]       [ ▶ ] [ ⏭ ]
            self.apply_adaptive_transport_ui(playing, loc);
            self.apply_album_art(track.art_url.as_deref());

            self.active_length_us.set(track.length_us);
            self.base_pos_us.set(track.position_us.max(0));
            *self.base_pos_at.borrow_mut() = playing.then(Instant::now);

            if let Some(len_us) = track.length_us.filter(|&l| l > 0) {
                let clamped = clamp_mpris_seek_position_us(track.position_us, Some(len_us));
                self.scrubber_box.set_visible(true);
                if !self.is_scrubbing.get() {
                    self.suppress_seek_signals.set(true);
                    self.seek_scale
                        .set_range(0.0, ((len_us as f64) / 1_000_000.0).max(1.0));
                    self.seek_scale.set_value((clamped as f64) / 1_000_000.0);
                    self.elapsed_label.set_text(&format_mpris_time_us(clamped));
                    self.total_label.set_text(&format_mpris_time_us(len_us));
                    self.suppress_seek_signals.set(false);
                }
            } else {
                self.scrubber_box.set_visible(false);
            }
        } else {
            self.active_bus.borrow_mut().take();
            self.selected_bus.borrow_mut().take();
            self.active_playing.set(false);
            self.active_length_us.set(None);
            self.base_pos_us.set(0);
            self.base_pos_at.borrow_mut().take();
            self.scrubber_box.set_visible(false);
            self.status_dot.remove_css_class("playing");
            self.status_label.set_text(tr(loc, "空闲", "Idle"));
            self.player_name_label.set_visible(false);
            self.title_label.remove_css_class("nd-user-content");
            self.subtitle_label.remove_css_class("nd-user-content");
            self.title_label
                .set_text(tr(loc, "暂无活跃媒体播放", "No Active Media"));
            self.subtitle_label.set_text(tr(
                loc,
                "启动播放器后可在此直接控制进度与切歌",
                "Start a player to control playback & progress",
            ));
            self.apply_adaptive_transport_ui(false, loc);
            self.apply_album_art(None);
        }

        self.sync_playback_timer();
    }

    fn apply_adaptive_transport_ui(&self, playing: bool, loc: UiLocale) {
        if playing {
            self.left_icon
                .set_icon_name(Some("media-seek-backward-symbolic"));
            self.left_seek_label.set_visible(true);
            set_accessible_tooltip(
                &self.left_btn,
                tr(loc, "快退 15 秒 (←)", "Rewind 15s (←)"),
            );

            self.play_icon
                .set_icon_name(Some("media-playback-pause-symbolic"));
            set_accessible_tooltip(&self.play_btn, tr(loc, "暂停 (空格)", "Pause (Space)"));

            self.right_icon
                .set_icon_name(Some("media-seek-forward-symbolic"));
            self.right_seek_label.set_visible(true);
            set_accessible_tooltip(
                &self.right_btn,
                tr(loc, "快进 15 秒 (→)", "Forward 15s (→)"),
            );
        } else {
            self.left_icon
                .set_icon_name(Some("media-skip-backward-symbolic"));
            self.left_seek_label.set_visible(false);
            set_accessible_tooltip(
                &self.left_btn,
                tr(loc, "上一首 (←)", "Previous Track (←)"),
            );

            self.play_icon
                .set_icon_name(Some("media-playback-start-symbolic"));
            set_accessible_tooltip(&self.play_btn, tr(loc, "播放 (空格)", "Play (Space)"));

            self.right_icon
                .set_icon_name(Some("media-skip-forward-symbolic"));
            self.right_seek_label.set_visible(false);
            set_accessible_tooltip(
                &self.right_btn,
                tr(loc, "下一首 (→)", "Next Track (→)"),
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_island_progress_ticker(
    pos_ref: &Rc<Cell<i64>>,
    at_ref: &Rc<RefCell<Option<Instant>>>,
    len_ref: &Rc<Cell<Option<i64>>>,
    playing_ref: &Rc<Cell<bool>>,
    mapped_ref: &Rc<Cell<bool>>,
    scrub_ref: &Rc<Cell<bool>>,
    sup_ref: &Rc<Cell<bool>>,
    tick_slot: &Rc<RefCell<Option<glib::SourceId>>>,
    scale: &gtk4::Scale,
    el_lbl: &gtk4::Label,
) {
    let pos_r = Rc::clone(pos_ref);
    let at_r = Rc::clone(at_ref);
    let len_r = Rc::clone(len_ref);
    let play_r = Rc::clone(playing_ref);
    let map_r = Rc::clone(mapped_ref);
    let sc_r = Rc::clone(scrub_ref);
    let sup_r = Rc::clone(sup_ref);
    let slot_r = Rc::clone(tick_slot);
    let scale_c = scale.clone();
    let el_c = el_lbl.clone();

    let src = glib::timeout_add_local(Duration::from_secs(1), move || {
        if !map_r.get() || !play_r.get() {
            slot_r.borrow_mut().take();
            return glib::ControlFlow::Break;
        }
        let Some(len_us) = len_r.get().filter(|&l| l > 0) else {
            slot_r.borrow_mut().take();
            return glib::ControlFlow::Break;
        };
        if sc_r.get() {
            return glib::ControlFlow::Continue;
        }
        let elapsed_us = at_r
            .borrow()
            .map_or(0_i64, |t| i64::try_from(t.elapsed().as_micros()).unwrap_or(0));
        let cur_us =
            clamp_mpris_seek_position_us(pos_r.get().saturating_add(elapsed_us), Some(len_us));
        sup_r.set(true);
        scale_c.set_value((cur_us as f64) / 1_000_000.0);
        el_c.set_text(&format_mpris_time_us(cur_us));
        sup_r.set(false);
        glib::ControlFlow::Continue
    });
    *tick_slot.borrow_mut() = Some(src);
}

fn set_accessible_tooltip(widget: &impl IsA<gtk4::Widget>, tip: &str) {
    let w = widget.as_ref();
    w.set_tooltip_text(Some(tip));
    w.update_property(&[gtk4::accessible::Property::Label(tip)]);
}
