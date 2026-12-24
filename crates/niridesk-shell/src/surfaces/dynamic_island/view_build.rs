//! `DynamicIslandSurface::new` GTK4 layer-shell widget construction, input controllers,
//! and accessible tooltip helper.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk4::prelude::*;
use gtk4_layer_shell::{KeyboardMode, Layer};
use niridesk_design::tr;
use niridesk_ipc::{MediaCommand, ShellSurface, SurfaceAction};
use niridesk_sys::MprisTrackInfo;
use niridesk_sys::dbus_services::{clamp_mpris_seek_position_us, cycle_mpris_player_bus};
use tokio::sync::mpsc::UnboundedSender;

use super::DynamicIslandSurface;
use super::types::{ISLAND_ART_SIZE_PX, ISLAND_WIDTH_PX, IslandSideAction, resolve_island_side_actions};
use crate::state::{ShellModel, UiEvent};
use crate::surfaces::mpris_shared::{AlbumArtCache, format_mpris_time_us};
use crate::surfaces::{
    anchor_dynamic_island, init_layer_window, install_reliable_focus_grab,
    resolve_first_available_icon,
};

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

}

pub(super) fn set_accessible_tooltip(widget: &impl IsA<gtk4::Widget>, tip: &str) {
    let w = widget.as_ref();
    w.set_tooltip_text(Some(tip));
    w.update_property(&[gtk4::accessible::Property::Label(tip)]);
}
