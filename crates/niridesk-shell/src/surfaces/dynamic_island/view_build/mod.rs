//! `DynamicIslandSurface::new` GTK4 layer-shell widget construction, input controllers,
//! and accessible tooltip helper.
//!
//! - `state`: shared reactive `Rc` state cells for one island instance.
//! - `header`: Row 1 (album art, metadata labels, status dot, close & player-switcher buttons).
//! - `scrubber`: Row 2 (progress scale, elapsed/total readout, scrub gesture, seek debounce).
//! - `transport`: Row 3 (state-adaptive transport buttons & shared click/key dispatch closures).
//! - `controllers`: hover tracking, capture-phase keyboard shortcuts, and focus-loss dismissal.
//! - **Does NOT own**: 1 Hz ticker, album art loading, or model sync (`runtime_sync`).

mod controllers;
mod header;
mod scrubber;
mod state;
mod transport;
#[cfg(test)]
mod tests;

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4_layer_shell::{KeyboardMode, Layer};
use niridesk_design::tr;
use tokio::sync::mpsc::UnboundedSender;

use super::DynamicIslandSurface;
use super::types::ISLAND_WIDTH_PX;
use crate::state::{ShellModel, UiEvent};
use crate::surfaces::{anchor_dynamic_island, init_layer_window, install_reliable_focus_grab};

impl DynamicIslandSurface {
    /// Constructs the Dynamic Island overlay window, wires all controllers, and performs the
    /// initial sync from `model`.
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

        let state = state::IslandUiState::new(loc);

        let revealer = gtk4::Revealer::new();
        // Crossfade keeps Wayland surface geometry constant so Mesa EGL never reallocates buffers mid-reveal.
        revealer.set_transition_type(gtk4::RevealerTransitionType::Crossfade);
        revealer.set_transition_duration(if model.theme.reduced_motion { 0 } else { 140 });
        revealer.set_reveal_child(true);

        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
        card.add_css_class("nd-dynamic-island");
        card.set_size_request(ISLAND_WIDTH_PX, -1);

        let header = header::build_header_row(loc, &state, &ui_tx);
        let scrubber = scrubber::build_scrubber_section(&state, &ui_tx);
        let transport = transport::build_transport_section(
            &state,
            &scrubber.seek_scale,
            &scrubber.elapsed_label,
            &ui_tx,
        );

        card.append(&header.row);
        card.append(&scrubber.scrubber_box);
        card.append(&transport.transport_row);

        controllers::install_input_controllers(
            &window,
            &card,
            &scrubber.seek_scale,
            &state,
            &transport,
            &ui_tx,
        );

        revealer.set_child(Some(&card));
        crate::surfaces::frame_clock::set_reusable_layer_child(&window, &revealer);
        install_reliable_focus_grab(&window, &transport.play_btn, &state.pending_focus);

        let surface = Self {
            window,
            revealer,
            anim_gen: Rc::new(Cell::new(0)),
            art_image: header.art_image,
            title_label: header.title_label,
            subtitle_label: header.subtitle_label,
            status_dot: header.status_dot,
            status_label: header.status_label,
            player_name_label: header.player_name_label,
            player_switch_btn: header.player_switch_btn,
            player_count_label: header.player_count_label,
            close_btn: header.close_btn,
            scrubber_box: scrubber.scrubber_box,
            seek_scale: scrubber.seek_scale,
            elapsed_label: scrubber.elapsed_label,
            total_label: scrubber.total_label,
            left_btn: transport.left_btn,
            left_icon: transport.left_icon,
            left_seek_label: transport.left_seek_label,
            play_btn: transport.play_btn,
            play_icon: transport.play_icon,
            right_btn: transport.right_btn,
            right_icon: transport.right_icon,
            right_seek_label: transport.right_seek_label,
            mpris_players: state.mpris_players,
            selected_bus: state.selected_bus,
            active_bus: state.active_bus,
            art_cache: state.art_cache,
            art_url_loaded: state.art_url_loaded,
            art_gen: state.art_gen,
            base_pos_us: state.base_pos_us,
            base_pos_at: state.base_pos_at,
            active_length_us: state.active_length_us,
            active_playing: state.active_playing,
            has_track: state.has_track,
            is_mapped: state.is_mapped,
            pointer_inside: state.pointer_inside,
            is_scrubbing: state.is_scrubbing,
            had_active_focus: state.had_active_focus,
            suppress_seek_signals: state.suppress_seek_signals,
            seek_debounce_id: state.seek_debounce_id,
            playback_tick_id: state.playback_tick_id,
            pending_focus: state.pending_focus,
            locale: state.locale,
        };
        surface.bind_window_lifecycle(&ui_tx);
        surface.sync_from_model(model);
        surface
    }
}

/// Synchronizes visual hover tooltip text and accessible label for a widget.
pub(in crate::surfaces::dynamic_island) fn set_accessible_tooltip(
    widget: &impl IsA<gtk4::Widget>,
    tip: &str,
) {
    let w = widget.as_ref();
    w.set_tooltip_text(Some(tip));
    w.update_property(&[gtk4::accessible::Property::Label(tip)]);
}
