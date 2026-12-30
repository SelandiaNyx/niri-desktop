//! Surface 2: `Quick Control Deck` (`namespace = "niridesk-deck"`, `Layer::Overlay`, `KeyboardMode::Exclusive`).
//!
//! `384px` wide edge-anchored bento control deck next to Spatial Rail (`8px` margin, `16px` inner
//! `GtkRevealer` shadow margin, `PropagationPhase::Capture` `Esc` to close + `Tab`/arrow navigation
//! across sliders, bento buttons & wireless peripheral battery card, 100% single-language
//! `ZhCn`/`EnUs` copy), decomposed into cohesive submodules:
//! - [`audio_brightness`]: Master volume / `150%` overamp / inline PipeWire sink selector,
//!   brightness slider, Night Light toggle, and Studio deep-jumps.
//! - [`connectivity`]: Wi-Fi & Bluetooth bento tiles, inline scan/pair drawers, Wireless
//!   Peripheral Batteries card, and Studio network/peripheral deep-jumps.
//! - [`power_theme`]: Header (`NiriDesk`, uptime, wallpaper, Studio, Lock, Power), DND,
//!   Stay Awake, Performance summary/`Auto`, 4-stage `PerfMode` pills, and live Archetype/Polarity.
//! - [`focus_timer`]: Compact collapsible Pomodoro / Deep Work / 20-20-20 Eye-Break capsule
//!   using pure `Instant`-based state surviving `unrealize` with zero timers when stopped/paused.
//! - [`media_telemetry`]: MPRIS media player controls, live CPU/GPU/RAM metrics, on-demand Cairo
//!   CPU/GPU waveforms, and Studio telemetry deep-jump.
//! - [`cast_strip`]: Conditional screencast control bar (hidden when zero casts are active).
//! - [`helpers`]: Shared widget/tooltip/deep-jump helpers and weak-ref accordion mutual exclusion.
//! - [`keyboard`]: Capture-phase weak-ref `Esc`/focus-ring/slider/bento keyboard controller.
//! - `tests`: Offscreen GTK4 + Cairo unit tests verifying API parity, deep-jumps, and copy purity.
//!
//! Preserves 100% public API parity on [`QuickDeckSurface`] so `daemon/*` and `surfaces/mod.rs`
//! compile untouched.

mod audio_brightness;
mod brightness_controls;
mod audio_targets;
mod cast_strip;
mod connectivity;
pub(crate) mod focus_timer;
mod helpers;
mod keyboard;
mod media_telemetry;
mod per_app_mixer;
mod power_theme;

#[cfg(test)]
mod tests;

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4_layer_shell::{KeyboardMode, Layer};
use niridesk_design::tr;
use tokio::sync::mpsc::UnboundedSender;

use audio_brightness::AudioBrightnessSection;
use cast_strip::CastStripSection;
use connectivity::ConnectivitySection;
use focus_timer::FocusTimerSection;
use helpers::{
    apply_expander_pair, build_studio_jump_button, make_ellipsized_list_row,
    send_open_studio_card, set_accessible_tooltip, set_active_class, wire_accordion_button,
};
#[cfg(test)]
use keyboard::step_ring_index;
use keyboard::{DeckKeyboardTargets, install_deck_keyboard_controller};
use media_telemetry::MediaTelemetrySection;
use power_theme::{DeckHeader, PowerThemeSection};

use crate::state::{QuickDeckSection, ShellModel, UiEvent};
use crate::surfaces::{
    FlyoutKind, anchor_flyout_for_kind, animate_revealer_close, animate_revealer_open,
    init_layer_window, install_reliable_focus_grab, resolve_first_available_icon,
    resolve_monitor_height_px, trigger_reliable_focus_grab,
};

pub struct QuickDeckSurface {
    pub window: gtk4::ApplicationWindow,
    revealer: gtk4::Revealer,
    anim_gen: Rc<Cell<u64>>,
    card: gtk4::Box,
    bento_grid: gtk4::Grid,
    header: DeckHeader,
    audio_brightness: AudioBrightnessSection,
    connectivity: ConnectivitySection,
    power_theme: PowerThemeSection,
    focus_timer: FocusTimerSection,
    media_telemetry: MediaTelemetrySection,
    cast_strip: CastStripSection,
    pending_focus: Rc<Cell<bool>>,
}

impl QuickDeckSurface {
    pub fn new(
        app: &gtk4::Application,
        model: &ShellModel,
        ui_tx: UnboundedSender<UiEvent>,
    ) -> Self {
        let loc = model.locale();
        let window = gtk4::ApplicationWindow::new(app);
        window.set_title(Some(tr(
            loc,
            "NiriDesk 快捷控制舱",
            "NiriDesk Quick Control Deck",
        )));
        init_layer_window(
            &window,
            "niridesk-deck",
            Layer::Overlay,
            KeyboardMode::Exclusive,
        );
        anchor_flyout_for_kind(&window, model.snapshot.rail_edge, FlyoutKind::QuickDeck);

        let pending_focus = Rc::new(Cell::new(false));
        let jump_icon = resolve_first_available_icon(&["go-next-symbolic", "emblem-system-symbolic"]);

        let revealer = gtk4::Revealer::new();
        // Crossfade keeps the Wayland surface dimensions constant during open/close instead of
        // morphing width/height across intermediate Slide steps (which forces Mesa EGL `/dmabuf`
        // backbuffer reallocations and ~36ms frame stalls).
        revealer.set_transition_type(gtk4::RevealerTransitionType::Crossfade);
        revealer.set_transition_duration(if model.theme.reduced_motion { 0 } else { 150 });
        revealer.set_reveal_child(true);

        let gap = i32::from(model.theme.geometry.layout_gap_px).max(4);
        let sub_gap = (gap / 2).max(4);

        let card = gtk4::Box::new(gtk4::Orientation::Vertical, gap);
        card.add_css_class("nd-quick-deck");
        card.set_size_request(384, -1);
        card.set_margin_top(0);
        card.set_margin_bottom(0);
        card.set_margin_start(0);
        card.set_margin_end(0);

        let header = DeckHeader::build(model, &ui_tx);
        card.append(&header.row);

        let audio_brightness =
            AudioBrightnessSection::build(model, gap, sub_gap, jump_icon, ui_tx.clone());
        card.append(&audio_brightness.card);

        let bento_grid = gtk4::Grid::new();
        bento_grid.set_column_spacing(gap.min(10) as u32);
        bento_grid.set_row_spacing(gap.min(10) as u32);
        bento_grid.set_column_homogeneous(true);

        let connectivity =
            ConnectivitySection::build(model, &bento_grid, sub_gap, jump_icon, ui_tx.clone());
        let power_theme =
            PowerThemeSection::build(model, &bento_grid, sub_gap, jump_icon, &ui_tx);

        let focus_timer = FocusTimerSection::build(model, &ui_tx);
        let media_telemetry = MediaTelemetrySection::build(model, gap, jump_icon, &ui_tx);
        let cast_strip = CastStripSection::build(loc, &ui_tx);

        // Accordion wiring: opening one inline drawer collapses the others and refreshes on demand
        wire_accordion_button(
            &audio_brightness.sink_expand_btn,
            &audio_brightness.sink_revealer,
            [
                (&audio_brightness.per_app_mixer.revealer, &audio_brightness.per_app_mixer.expand_btn),
                (&connectivity.wifi_revealer, &connectivity.wifi_expand_btn),
                (&connectivity.bt_revealer, &connectivity.bt_expand_btn),
                (&focus_timer.controls_revealer, &focus_timer.expand_btn),
            ],
            None,
            false,
        );
        wire_accordion_button(
            &audio_brightness.per_app_mixer.expand_btn,
            &audio_brightness.per_app_mixer.revealer,
            [
                (&audio_brightness.sink_revealer, &audio_brightness.sink_expand_btn),
                (&connectivity.wifi_revealer, &connectivity.wifi_expand_btn),
                (&connectivity.bt_revealer, &connectivity.bt_expand_btn),
                (&focus_timer.controls_revealer, &focus_timer.expand_btn),
            ],
            None,
            true,
        );
        wire_accordion_button(
            &connectivity.wifi_expand_btn,
            &connectivity.wifi_revealer,
            [
                (&audio_brightness.sink_revealer, &audio_brightness.sink_expand_btn),
                (&audio_brightness.per_app_mixer.revealer, &audio_brightness.per_app_mixer.expand_btn),
                (&connectivity.bt_revealer, &connectivity.bt_expand_btn),
                (&focus_timer.controls_revealer, &focus_timer.expand_btn),
            ],
            Some((ui_tx.clone(), UiEvent::RefreshWifiCache)),
            false,
        );
        wire_accordion_button(
            &connectivity.bt_expand_btn,
            &connectivity.bt_revealer,
            [
                (&audio_brightness.sink_revealer, &audio_brightness.sink_expand_btn),
                (&audio_brightness.per_app_mixer.revealer, &audio_brightness.per_app_mixer.expand_btn),
                (&connectivity.wifi_revealer, &connectivity.wifi_expand_btn),
                (&focus_timer.controls_revealer, &focus_timer.expand_btn),
            ],
            Some((ui_tx.clone(), UiEvent::RefreshBluetooth)),
            false,
        );
        wire_accordion_button(
            &focus_timer.expand_btn,
            &focus_timer.controls_revealer,
            [
                (&audio_brightness.sink_revealer, &audio_brightness.sink_expand_btn),
                (&audio_brightness.per_app_mixer.revealer, &audio_brightness.per_app_mixer.expand_btn),
                (&connectivity.wifi_revealer, &connectivity.wifi_expand_btn),
                (&connectivity.bt_revealer, &connectivity.bt_expand_btn),
            ],
            None,
            false,
        );

        card.append(&bento_grid);
        card.append(&connectivity.wifi_revealer);
        card.append(&connectivity.bt_revealer);
        card.append(&connectivity.wireless_card);
        card.append(&power_theme.perf_strip);

        card.append(&media_telemetry.mpris_card);
        card.append(&cast_strip.bar);
        card.append(&focus_timer.card);
        card.append(&media_telemetry.tele_card);

        focus_timer.bind_window_lifecycle(&window);
        media_telemetry.bind_window_lifecycle(&window, &ui_tx);

        let outer_scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .propagate_natural_height(true)
            .propagate_natural_width(true)
            .max_content_height((resolve_monitor_height_px() - 64).clamp(420, 920))
            .build();
        outer_scroll.set_child(Some(&card));

        revealer.set_child(Some(&outer_scroll));
        crate::surfaces::frame_clock::set_reusable_layer_child(&window, &revealer);

        install_reliable_focus_grab(&window, &audio_brightness.vol_scale, &pending_focus);

        let horizontal_rows: Vec<Vec<gtk4::Widget>> = vec![
            vec![
                header.next_wp_btn.clone().upcast(),
                header.studio_btn.clone().upcast(),
                header.lock_btn.clone().upcast(),
                header.pwr_btn.clone().upcast(),
            ],
            vec![
                audio_brightness.mic_mute_btn.clone().upcast(),
                audio_brightness.overamp_btn.clone().upcast(),
                audio_brightness.per_app_mixer.expand_btn.clone().upcast(),
                audio_brightness.sink_expand_btn.clone().upcast(),
            ],
            vec![
                audio_brightness.night_light_btn.clone().upcast(),
                audio_brightness.display_studio_btn.clone().upcast(),
            ],
            vec![
                connectivity.wifi_toggle_btn.clone().upcast(),
                connectivity.wifi_expand_btn.clone().upcast(),
                connectivity.wifi_studio_btn.clone().upcast(),
                connectivity.bt_toggle_btn.clone().upcast(),
                connectivity.bt_expand_btn.clone().upcast(),
                connectivity.bt_studio_btn.clone().upcast(),
            ],
            vec![
                power_theme.dnd_card.clone().upcast(),
                power_theme.awake_card.clone().upcast(),
            ],
            vec![
                power_theme.perf_studio_btn.clone().upcast(),
                power_theme.perf_auto_btn.clone().upcast(),
                power_theme.arch_cycle_btn.clone().upcast(),
                power_theme.polarity_btn.clone().upcast(),
            ],
            vec![
                connectivity.wireless_refresh_btn.clone().upcast(),
                connectivity.wireless_manage_btn.clone().upcast(),
            ],
            vec![
                power_theme.perf_stage_btns[0].clone().upcast(),
                power_theme.perf_stage_btns[1].clone().upcast(),
                power_theme.perf_stage_btns[2].clone().upcast(),
                power_theme.perf_stage_btns[3].clone().upcast(),
            ],
            vec![
                media_telemetry.mpris_prev_btn.clone().upcast(),
                media_telemetry.mpris_play_btn.clone().upcast(),
                media_telemetry.mpris_next_btn.clone().upcast(),
                media_telemetry.mpris_player_btn.clone().upcast(),
            ],
            vec![
                focus_timer.preset_cycle_btn.clone().upcast(),
                focus_timer.play_pause_btn.clone().upcast(),
                focus_timer.expand_btn.clone().upcast(),
            ],
            vec![
                focus_timer.preset_btns[0].clone().upcast(),
                focus_timer.preset_btns[1].clone().upcast(),
                focus_timer.preset_btns[2].clone().upcast(),
                focus_timer.skip_btn.clone().upcast(),
                focus_timer.reset_btn.clone().upcast(),
            ],
        ];
        install_deck_keyboard_controller(
            &window,
            DeckKeyboardTargets {
                card: &card,
                audio_brightness: &audio_brightness,
                connectivity: &connectivity,
                focus_timer: &focus_timer,
                horizontal_rows,
            },
            ui_tx,
        );

        let surface = Self {
            window,
            revealer,
            anim_gen: Rc::new(Cell::new(0)),
            card,
            bento_grid,
            header,
            audio_brightness,
            connectivity,
            power_theme,
            focus_timer,
            media_telemetry,
            cast_strip,
            pending_focus,
        };
        surface.sync_from_model(model);
        surface
    }

    pub fn grab_initial_focus(&self) {
        trigger_reliable_focus_grab(&self.audio_brightness.vol_scale, &self.pending_focus);
    }

    /// Lightweight header uptime refresh when `QuickDeck` re-opens cleanly (`quick_deck_dirty == false`).
    pub fn refresh_header_uptime(&self, model: &ShellModel) {
        self.header.sync_theme_only(model);
    }

    pub fn animate_open(&self, reduced_motion: bool) {
        animate_revealer_open(&self.revealer, 150, reduced_motion, &self.anim_gen);
    }

    pub fn animate_close(&self, reduced_motion: bool) {
        animate_revealer_close(&self.revealer, 150, reduced_motion, &self.anim_gen);
    }

    pub fn expanded_section(&self) -> QuickDeckSection {
        if self.audio_brightness.sink_revealer.reveals_child()
            || self.audio_brightness.per_app_mixer.revealer.reveals_child()
        {
            QuickDeckSection::Audio
        } else if self.connectivity.wifi_revealer.reveals_child() {
            QuickDeckSection::Wifi
        } else if self.connectivity.bt_revealer.reveals_child() {
            QuickDeckSection::Bluetooth
        } else {
            QuickDeckSection::None
        }
    }

    pub fn update_mpris_players(
        &self,
        tracks: Vec<niridesk_sys::MprisTrackInfo>,
        model: &ShellModel,
    ) {
        self.media_telemetry.update_mpris_players(tracks, model);
    }

    pub fn expand_section(&self, section: QuickDeckSection) {
        self.audio_brightness
            .set_sink_expanded(section == QuickDeckSection::Audio);
        self.audio_brightness.set_apps_expanded(false);
        self.connectivity
            .set_wifi_expanded(section == QuickDeckSection::Wifi);
        self.connectivity
            .set_bt_expanded(section == QuickDeckSection::Bluetooth);
    }

    /// Lightweight slider/mute/overamp update during rapid drag or key step events without tearing down lists.
    pub fn sync_sliders_only(&self, model: &ShellModel) {
        self.audio_brightness.sync_sliders_only(model);
    }

    pub fn update_anchor(&self, model: &ShellModel) {
        self.revealer
            .set_transition_type(gtk4::RevealerTransitionType::Crossfade);
        let rev_dur = if model.theme.reduced_motion { 0 } else { 150 };
        self.revealer.set_transition_duration(rev_dur);
        self.audio_brightness
            .set_reduced_motion(model.theme.reduced_motion);
        self.connectivity
            .set_reduced_motion(model.theme.reduced_motion);
        self.focus_timer
            .set_reduced_motion(model.theme.reduced_motion);
        anchor_flyout_for_kind(&self.window, model.snapshot.rail_edge, FlyoutKind::QuickDeck);
    }

    /// Fast `O(1)` update for live theme, corner-profile, or spacing changes while `QuickDeck`
    /// is open without clearing/rebuilding device list boxes or resetting accessible labels.
    pub fn sync_theme_only(&self, model: &ShellModel) {
        let gap = i32::from(model.theme.geometry.layout_gap_px).max(4);
        let sub_gap = (gap / 2).max(4);
        self.apply_layout_spacing(gap, sub_gap, model.theme.reduced_motion);
        self.header.sync_theme_only(model);
        self.power_theme.sync_theme_only(model);
        self.media_telemetry.sync_theme_only(model);
    }

    pub(crate) fn sync_sharing(&self, model: &ShellModel) {
        self.cast_strip.sync(model, model.locale());
    }

    pub fn sync_from_model(&self, model: &ShellModel) {
        let loc = model.locale();
        let gap = i32::from(model.theme.geometry.layout_gap_px).max(4);
        let sub_gap = (gap / 2).max(4);
        self.apply_layout_spacing(gap, sub_gap, model.theme.reduced_motion);

        self.window.set_title(Some(tr(
            loc,
            "NiriDesk 快捷控制舱",
            "NiriDesk Quick Control Deck",
        )));

        self.header.sync_from_model(model);
        self.audio_brightness.sync_from_model(model);
        self.connectivity.sync_from_model(model);
        self.power_theme.sync_from_model(model);
        self.focus_timer.sync_from_model(model);
        self.media_telemetry.sync_from_model(model);
        self.cast_strip.sync(model, loc);
    }

    pub fn collapse_expanders(&self) {
        self.audio_brightness.set_sink_expanded(false);
        self.audio_brightness.set_apps_expanded(false);
        self.connectivity.set_wifi_expanded(false);
        self.connectivity.set_bt_expanded(false);
        self.focus_timer.set_expanded(false);
    }

    pub fn handle_synthetic_key(&self, keyval: u32) -> bool {
        keyval == 0xff1b
    }

    fn apply_layout_spacing(&self, gap: i32, sub_gap: i32, reduced_motion: bool) {
        self.card.set_spacing(gap);
        self.card.set_margin_top(0);
        self.card.set_margin_bottom(0);
        self.card.set_margin_start(0);
        self.card.set_margin_end(0);
        self.bento_grid.set_column_spacing(gap.min(10) as u32);
        self.bento_grid.set_row_spacing(gap.min(10) as u32);
        self.audio_brightness.set_spacing(gap);
        self.connectivity.set_spacing(sub_gap);
        self.power_theme.set_spacing(sub_gap);
        self.revealer
            .set_transition_duration(if reduced_motion { 0 } else { 150 });
    }
}
