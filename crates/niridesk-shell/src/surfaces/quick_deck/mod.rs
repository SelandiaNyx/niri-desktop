//! Surface 2: `Quick Control Deck` (`namespace = "niridesk-deck"`, `Layer::Overlay`, `KeyboardMode::Exclusive`).
//!
//! `384px` wide edge-anchored bento control deck next to Spatial Rail (`8px` margin, `16px` inner
//! `GtkRevealer` shadow margin, `PropagationPhase::Capture` `Esc` to close + `Tab`/arrow navigation
//! across sliders, bento buttons & wireless peripheral battery card, 100% single-language
//! `ZhCn`/`EnUs` copy), decomposed into five cohesive submodules:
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
//! - `tests`: Offscreen GTK4 + Cairo unit tests verifying API parity, deep-jumps, and copy purity.
//!
//! Preserves 100% public API parity on [`QuickDeckSurface`] so `daemon/*` and `surfaces/mod.rs`
//! compile untouched.

mod audio_brightness;
mod connectivity;
pub(crate) mod focus_timer;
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
use niridesk_ipc::{ShellSurface, StudioTab, SurfaceAction};
use tokio::sync::mpsc::UnboundedSender;

use audio_brightness::AudioBrightnessSection;
use connectivity::ConnectivitySection;
use focus_timer::FocusTimerSection;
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
    cast_bar: gtk4::Box,
    cast_bar_label: gtk4::Label,
    cast_dyn_box: gtk4::Box,
    cast_win_btn: gtk4::Button,
    cast_mon_btn: gtk4::Button,
    cast_clr_btn: gtk4::Button,
    cast_stop_btn: gtk4::Button,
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

        // Conditional screencast control strip (hidden completely when 0 active casts).
        let cast_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        cast_bar.add_css_class("nd-subcard");
        cast_bar.set_visible(false);
        let cast_bar_label = gtk4::Label::new(None);
        cast_bar_label.add_css_class("nd-caption");
        cast_bar_label.set_hexpand(true);
        cast_bar_label.set_halign(gtk4::Align::Start);
        cast_bar_label.set_ellipsize(pango::EllipsizeMode::End);
        cast_bar.append(&cast_bar_label);
        let cast_dyn_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        let cast_win_btn = gtk4::Button::with_label(tr(loc, "窗口", "Win"));
        cast_win_btn.add_css_class("nd-chip");
        cast_win_btn.set_cursor_from_name(Some("pointer"));
        {
            let tx = ui_tx.clone();
            cast_win_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::CastSetWindow(None));
            });
        }
        let cast_mon_btn = gtk4::Button::with_label(tr(loc, "屏幕", "Mon"));
        cast_mon_btn.add_css_class("nd-chip");
        cast_mon_btn.set_cursor_from_name(Some("pointer"));
        {
            let tx = ui_tx.clone();
            cast_mon_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::CastSetMonitor(None));
            });
        }
        let cast_clr_btn = gtk4::Button::with_label(tr(loc, "清空", "Clr"));
        cast_clr_btn.add_css_class("nd-chip");
        cast_clr_btn.set_cursor_from_name(Some("pointer"));
        {
            let tx = ui_tx.clone();
            cast_clr_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::CastClearTarget);
            });
        }
        cast_dyn_box.append(&cast_win_btn);
        cast_dyn_box.append(&cast_mon_btn);
        cast_dyn_box.append(&cast_clr_btn);
        cast_bar.append(&cast_dyn_box);
        let cast_stop_btn = gtk4::Button::with_label(tr(loc, "停止", "Stop"));
        cast_stop_btn.add_css_class("nd-record-pill");
        cast_stop_btn.set_cursor_from_name(Some("pointer"));
        {
            let tx = ui_tx.clone();
            cast_stop_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::CastStopAll);
            });
        }
        cast_bar.append(&cast_stop_btn);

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
            Some((ui_tx.clone(), UiEvent::RefreshWifiScan)),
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
        card.append(&cast_bar);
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
        window.set_child(Some(&revealer));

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
            &card,
            &audio_brightness,
            &connectivity,
            &focus_timer,
            horizontal_rows,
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
            cast_bar,
            cast_bar_label,
            cast_dyn_box,
            cast_win_btn,
            cast_mon_btn,
            cast_clr_btn,
            cast_stop_btn,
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

        for (btn, lbl) in [
            (&self.cast_win_btn, tr(loc, "窗口", "Win")),
            (&self.cast_mon_btn, tr(loc, "屏幕", "Mon")),
            (&self.cast_clr_btn, tr(loc, "清空", "Clr")),
            (&self.cast_stop_btn, tr(loc, "停止", "Stop")),
        ] {
            if btn.label().as_deref() != Some(lbl) {
                btn.set_label(lbl);
            }
        }
        let cast_count = model.niri.casts.len();
        if cast_count == 0 {
            if self.cast_bar.is_visible() {
                self.cast_bar.set_visible(false);
            }
        } else {
            let is_dyn = model.niri.has_dynamic_cast();
            let has_stoppable = !model.niri.stoppable_session_ids().is_empty();
            let txt = match (loc, is_dyn) {
                (niridesk_ipc::UiLocale::ZhCn, true) => format!("动态投屏 {cast_count} 路"),
                (niridesk_ipc::UiLocale::ZhCn, false) => format!("活跃投屏 {cast_count} 路"),
                (niridesk_ipc::UiLocale::EnUs, true) => format!("{cast_count} dynamic cast(s)"),
                (niridesk_ipc::UiLocale::EnUs, false) => format!("{cast_count} active cast(s)"),
            };
            self.cast_bar_label.set_text(&txt);
            self.cast_dyn_box.set_visible(is_dyn);
            self.cast_stop_btn.set_visible(has_stoppable);
            self.cast_bar.set_visible(true);
        }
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

fn wire_accordion_button(
    btn: &gtk4::Button,
    own_rev: &gtk4::Revealer,
    others: [(&gtk4::Revealer, &gtk4::Button); 4],
    on_open_event: Option<(UnboundedSender<UiEvent>, UiEvent)>,
    own_is_text_chip: bool,
) {
    let btn_ref = btn.clone();
    let own_ref = own_rev.clone();
    let o0_rev = others[0].0.clone();
    let o0_btn = others[0].1.clone();
    let o1_rev = others[1].0.clone();
    let o1_btn = others[1].1.clone();
    let o2_rev = others[2].0.clone();
    let o2_btn = others[2].1.clone();
    let o3_rev = others[3].0.clone();
    let o3_btn = others[3].1.clone();
    btn.connect_clicked(move |_| {
        let next = !own_ref.reveals_child();
        if own_is_text_chip {
            own_ref.set_reveal_child(next);
            btn_ref.update_state(&[gtk4::accessible::State::Expanded(Some(next))]);
            set_active_class(&btn_ref, next);
        } else {
            apply_expander_pair(&own_ref, &btn_ref, next);
        }
        if next {
            for (r, b) in [
                (&o0_rev, &o0_btn),
                (&o1_rev, &o1_btn),
                (&o2_rev, &o2_btn),
                (&o3_rev, &o3_btn),
            ] {
                if b.has_css_class("nd-chip") {
                    r.set_reveal_child(false);
                    b.update_state(&[gtk4::accessible::State::Expanded(Some(false))]);
                    set_active_class(b, false);
                } else {
                    apply_expander_pair(r, b, false);
                }
            }
            if let Some((ref tx, ref ev)) = on_open_event {
                let _ = tx.send(ev.clone());
            }
        }
    });
}

fn install_deck_keyboard_controller(
    window: &gtk4::ApplicationWindow,
    card: &gtk4::Box,
    audio_brightness: &AudioBrightnessSection,
    connectivity: &ConnectivitySection,
    focus_timer: &FocusTimerSection,
    horizontal_rows: Vec<Vec<gtk4::Widget>>,
    ui_tx: UnboundedSender<UiEvent>,
) {
    let win_ref = window.clone();
    let card_ref = card.clone();
    let vs = audio_brightness.vol_scale.clone();
    let bs = audio_brightness.bright_scale.clone();
    let sink_rev = audio_brightness.sink_revealer.clone();
    let sink_btn = audio_brightness.sink_expand_btn.clone();
    let apps_rev = audio_brightness.per_app_mixer.revealer.clone();
    let apps_btn = audio_brightness.per_app_mixer.expand_btn.clone();
    let wifi_rev = connectivity.wifi_revealer.clone();
    let wifi_btn = connectivity.wifi_expand_btn.clone();
    let bt_rev = connectivity.bt_revealer.clone();
    let bt_btn = connectivity.bt_expand_btn.clone();
    let focus_rev = focus_timer.controls_revealer.clone();
    let focus_btn = focus_timer.expand_btn.clone();

    let key_ctrl = gtk4::EventControllerKey::new();
    key_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
    key_ctrl.connect_key_pressed(move |_, keyval, _, state| {
        let shift = state.contains(gdk4::ModifierType::SHIFT_MASK);

        if keyval == gdk4::Key::Escape {
            let collapsed_anchor = if apps_rev.reveals_child() {
                apps_rev.set_reveal_child(false);
                apps_btn.update_state(&[gtk4::accessible::State::Expanded(Some(false))]);
                set_active_class(&apps_btn, false);
                Some(apps_btn.clone())
            } else if sink_rev.reveals_child() {
                apply_expander_pair(&sink_rev, &sink_btn, false);
                Some(sink_btn.clone())
            } else if wifi_rev.reveals_child() {
                apply_expander_pair(&wifi_rev, &wifi_btn, false);
                Some(wifi_btn.clone())
            } else if bt_rev.reveals_child() {
                apply_expander_pair(&bt_rev, &bt_btn, false);
                Some(bt_btn.clone())
            } else if focus_rev.reveals_child() {
                apply_expander_pair(&focus_rev, &focus_btn, false);
                Some(focus_btn.clone())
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
                if focused == vs || focused.is_ancestor(&vs) || vs.is_ancestor(&focused) {
                    let _ = ui_tx.send(UiEvent::StepVolume(delta));
                    return glib::Propagation::Stop;
                }
                if focused == bs || focused.is_ancestor(&bs) || bs.is_ancestor(&focused) {
                    if bs.is_sensitive() {
                        let _ = ui_tx.send(UiEvent::StepBrightness(delta));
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
            if !try_step_horizontal_row(&win_ref, &horizontal_rows, step as isize) {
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
    rows: &[Vec<gtk4::Widget>],
    delta: isize,
) -> bool {
    let Some(cur) = GtkWindowExt::focus(window) else {
        return false;
    };
    for row in rows {
        let active: Vec<&gtk4::Widget> = row
            .iter()
            .filter(|w| w.is_visible() && w.is_sensitive() && w.is_mapped() && w.is_focusable())
            .collect();
        if let Some(pos) = active
            .iter()
            .position(|w| **w == cur || cur.is_ancestor(*w) || w.is_ancestor(&cur))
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
