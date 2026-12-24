//! `Spatial Rail` Center & End-Zone Status Pods: Clock, Recording Pill, Activity Capsule,
//! Quick Controls (Volume with discrete clamped scroll, Network, Bluetooth, Wireless Battery,
//! Performance Mode, Notification Bell), and System Actions (AI Drawer, Quick Deck, Power).
//!
//! ## What This Module Owns
//! - Center Zone widgets: tabular stacked/inline clock (`clock_btn`), pulsing screen-recording
//!   pill (`render_recording_pill`), and Activity Capsule (MPRIS, high-perf badge, awake dot).
//! - Quick Controls Pod (`controls_pod`): Volume button with `EventControllerScrollFlags::VERTICAL
//!   | DISCRETE` and `resolve_volume_scroll_step` (`[0..=100]` normal / `[0..=150]` overamp),
//!   Network & Bluetooth Quick-Deck deep triggers, wireless peripheral battery pill
//!   (`summarize_rail_wireless_battery`), performance mode cycle button, and notification bell/badge.
//! - System Actions Pod (`actions_pod`): AI Assistant Drawer (`Mod+A`), Quick Deck, Power Menu.
//!
//! ## What This Module Does NOT Own
//! - 4-way `DockEdge` orientation reflow & Layer-Shell anchoring (`layout_reflow`).
//! - Hardware telemetry cells (`telemetry`) or SNI tray icons (`sni_tray_ui`).

use std::cell::{Cell, RefCell};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{DockEdge, MediaCommand, PerfMode, ShellSurface, SurfaceAction, UiLocale};
use niridesk_sys::{
    EvaluatedRailCapsule, MprisPlaybackStatus, RailClockFormat, RailControlSlot,
    WirelessBatteryDevice, WirelessChargingState, format_rail_clock,
};
use tokio::sync::mpsc::UnboundedSender;

use super::bundled_icons::{build_tinted_ai_robot_texture, build_tinted_deck_sliders_texture};
use super::islands::RailIslandHost;
use super::layout_reflow::RailCellDims;
use super::set_accessible_tooltip;
use crate::state::{QuickDeckSection, ShellModel, UiEvent, local_clock_parts};
use crate::surfaces::quick_deck::focus_timer::{FocusTimerRailBadge, RailBadgeCallback};
use crate::surfaces::{
    notification_bell_icon_name, perf_mode_icon_name, resolve_first_available_icon,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WirelessPillSeverity {
    Normal,
    Warning,
    Critical,
    PermissionNeeded,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RailWirelessBatterySummary {
    pub icon_name: &'static str,
    pub label_text: String,
    pub severity: WirelessPillSeverity,
    pub tooltip: String,
}

/// Center-zone clock, screen-recording pill, and activity capsule widgets.
pub(super) struct CenterZoneSection {
    pub clock_btn: gtk4::Button,
    pub clock_box: gtk4::Box,
    pub clock_hh_label: gtk4::Label,
    pub clock_mm_label: gtk4::Label,
    pub clock_day_label: gtk4::Label,
    pub clock_inline_label: gtk4::Label,
    pub record_pill_btn: gtk4::Button,
    pub cast_pill_btn: gtk4::Button,
    pub recording_state: Rc<Cell<(bool, u64)>>,
    pub activity_capsule: gtk4::Box,
    pub focus_timer_btn: gtk4::Button,
    pub focus_timer_box: gtk4::Box,
    pub focus_timer_icon: gtk4::Image,
    pub focus_timer_label: gtk4::Label,
    pub focus_timer_badge: Rc<RefCell<Option<FocusTimerRailBadge>>>,
    pub mpris_btn: gtk4::Button,
    pub mpris_icon: gtk4::Image,
    pub mpris_title_label: gtk4::Label,
    pub perf_mode_badge: gtk4::Image,
    pub dnd_dot: gtk4::Image,
    pub mic_muted_dot: gtk4::Image,
    pub awake_dot: gtk4::Image,
    pub custom_capsules_box: gtk4::Box,
    last_capsules: RefCell<Vec<EvaluatedRailCapsule>>,
    capsule_sig: Cell<u64>,
    last_dnd_visible: Rc<Cell<bool>>,
    last_mic_muted_visible: Rc<Cell<bool>>,
    last_awake_visible: Rc<Cell<bool>>,
    last_perf_visible: Rc<Cell<bool>>,
    last_mpris_visible: Rc<Cell<bool>>,
    last_focus_timer_visible: Rc<Cell<bool>>,
    last_custom_capsules_visible: Rc<Cell<bool>>,
}

/// End-zone Quick Controls Pod and System Actions Pod widgets.
pub(super) struct ControlsAndActionsSection {
    pub controls_pod: gtk4::Box,
    pub actions_pod: gtk4::Box,
    pub vol_btn: gtk4::Button,
    pub vol_icon: gtk4::Image,
    pub volume_state: Rc<Cell<(u16, bool)>>,
    pub brightness_state: Rc<Cell<(u8, bool)>>,
    pub net_btn: gtk4::Button,
    pub net_icon: gtk4::Image,
    pub bt_btn: gtk4::Button,
    pub bt_icon: gtk4::Image,
    pub wireless_batt_btn: gtk4::Button,
    pub wireless_batt_box: gtk4::Box,
    pub wireless_batt_icon: gtk4::Image,
    pub wireless_batt_label: gtk4::Label,
    pub perf_btn: gtk4::Button,
    pub perf_icon: gtk4::Image,
    pub notif_btn: gtk4::Button,
    pub notif_box: gtk4::Box,
    pub notif_badge_label: gtk4::Label,
    pub notif_icon: gtk4::Image,
    pub ai_btn: gtk4::Button,
    pub ai_icon: gtk4::Image,
    pub deck_btn: gtk4::Button,
    pub deck_icon: gtk4::Image,
    last_control_order: RefCell<Vec<RailControlSlot>>,
    bundled_icon_tint: Cell<Option<BundledIconTintKey>>,
}

/// Cache key preventing redundant SVG rasterization of bundled AI/Deck symbolic icons
/// when theme ink/accent colors and active panel states have not changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BundledIconTintKey {
    ink: (u8, u8, u8),
    accent: (u8, u8, u8),
    ai_open: bool,
    deck_open: bool,
}

/// Resolve a clamped discrete volume scroll step (`±5%` per wheel notch) within
/// `[0..=100]` (normal) or `[0..=150]` (over-amplification enabled).
/// Returns `Some((next_percent, effective_delta))` when the bounded delta is non-zero.
pub(super) fn resolve_volume_scroll_step(
    dy: f64,
    current_percent: u16,
    overamp_enabled: bool,
) -> Option<(u16, i16)> {
    if dy.abs() < 0.05 {
        return None;
    }
    // Negative `dy` (scroll up) increases volume; multi-notch flicks are capped to `±4` notches
    // (`±20%`) per event so high-res scroll wheels stay predictable and comfortable.
    let steps = if dy.abs() >= 1.0 {
        dy.round().clamp(-4.0, 4.0) as i16
    } else if dy > 0.0 {
        1
    } else {
        -1
    };
    let raw_delta = -steps * 5;
    let ceiling = if overamp_enabled { 150_i32 } else { 100_i32 };
    let cur = i32::from(current_percent).clamp(0, ceiling);
    let next = (cur + i32::from(raw_delta)).clamp(0, ceiling) as u16;
    let effective_delta = (i32::from(next) - i32::from(current_percent)) as i16;
    if effective_delta == 0 {
        None
    } else {
        Some((next, effective_delta))
    }
}

/// Resolve a clamped discrete brightness scroll step (`±5%` per wheel notch) within `[5..=100]`
/// so accidental scroll gestures can never black out the monitor. Returns `None` when hardware
/// backlight control is unavailable, `|dy| < 0.05`, or already clamped at the bound.
pub(super) fn resolve_brightness_scroll_step(
    dy: f64,
    current_percent: u8,
    available: bool,
) -> Option<(u8, i16)> {
    if !available || dy.abs() < 0.05 {
        return None;
    }
    let steps = if dy.abs() >= 1.0 {
        dy.round().clamp(-4.0, 4.0) as i16
    } else if dy > 0.0 {
        1
    } else {
        -1
    };
    let raw_delta = -steps * 5;
    let cur = i32::from(current_percent).clamp(5, 100);
    let next = (cur + i32::from(raw_delta)).clamp(5, 100) as u8;
    let effective_delta = (i32::from(next) - i32::from(current_percent)) as i16;
    if effective_delta == 0 {
        None
    } else {
        Some((next, effective_delta))
    }
}

/// Compute a deterministic hash covering every visible state input of the Center Activity Capsule
/// so unchanged ticks perform zero GTK property/tooltip mutations or relayouts.
#[allow(clippy::too_many_arguments)]
pub(super) fn compute_activity_capsule_sig(
    loc: UiLocale,
    dnd_enabled: bool,
    mic_muted: bool,
    idle_inhibited: bool,
    perf_mode: PerfMode,
    mpris_visible: bool,
    mpris_playing: bool,
    mpris_title: &str,
    mpris_artist: &str,
) -> u64 {
    let mut hasher = DefaultHasher::new();
    loc.as_code().hash(&mut hasher);
    dnd_enabled.hash(&mut hasher);
    mic_muted.hash(&mut hasher);
    idle_inhibited.hash(&mut hasher);
    (perf_mode as u8).hash(&mut hasher);
    mpris_visible.hash(&mut hasher);
    mpris_playing.hash(&mut hasher);
    mpris_title.hash(&mut hasher);
    mpris_artist.hash(&mut hasher);
    hasher.finish()
}

/// Build the Center Zone (`clock_btn`, `record_pill_btn`, `activity_capsule`).
pub(super) fn build_center_zone(
    model: &ShellModel,
    ui_tx: &UnboundedSender<UiEvent>,
) -> CenterZoneSection {
    let loc = model.locale();

    let clock_btn = gtk4::Button::new();
    clock_btn.add_css_class("nd-icon-btn");
    clock_btn.set_cursor_from_name(Some("pointer"));

    let clock_box = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
    clock_box.set_halign(gtk4::Align::Center);
    clock_box.set_valign(gtk4::Align::Center);

    let clock_hh_label = gtk4::Label::new(Some("09"));
    clock_hh_label.add_css_class("nd-clock");
    clock_hh_label.add_css_class("nd-clock-hour");
    let clock_mm_label = gtk4::Label::new(Some("42"));
    clock_mm_label.add_css_class("nd-clock");
    clock_mm_label.add_css_class("nd-clock-minute");
    let clock_day_label = gtk4::Label::new(Some(""));
    clock_day_label.add_css_class("nd-overline");

    let clock_inline_label = gtk4::Label::new(Some("09:42"));
    clock_inline_label.add_css_class("nd-clock");
    clock_inline_label.set_visible(false);

    clock_box.append(&clock_hh_label);
    clock_box.append(&clock_mm_label);
    clock_box.append(&clock_day_label);
    clock_box.append(&clock_inline_label);
    clock_btn.set_child(Some(&clock_box));
    {
        let tx = ui_tx.clone();
        clock_btn.connect_clicked(move |_| {
            let _ = tx.send(UiEvent::Surface {
                surface: ShellSurface::Notifications,
                action: SurfaceAction::Toggle,
            });
        });
    }

    let recording_state = Rc::new(Cell::new((
        model.snapshot.recording_active,
        model.recording_elapsed_ms,
    )));
    let record_pill_btn = gtk4::Button::with_label(tr(loc, "● 录制", "● REC"));
    record_pill_btn.add_css_class("nd-record-pill");
    record_pill_btn.set_cursor_from_name(Some("pointer"));
    record_pill_btn.set_visible(false);
    {
        let tx = ui_tx.clone();
        record_pill_btn.connect_clicked(move |_| {
            let _ = tx.send(UiEvent::ToggleScreenRecord);
        });
    }

    let cast_pill_btn = gtk4::Button::with_label(tr(loc, "投屏", "CAST"));
    cast_pill_btn.add_css_class("nd-pill");
    cast_pill_btn.set_cursor_from_name(Some("pointer"));
    cast_pill_btn.set_visible(false);
    {
        let tx = ui_tx.clone();
        cast_pill_btn.connect_clicked(move |_| {
            let _ = tx.send(UiEvent::OpenCastMenu);
        });
    }

    let activity_capsule = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    activity_capsule.add_css_class("nd-rail-capsule");
    activity_capsule.set_halign(gtk4::Align::Center);
    activity_capsule.set_valign(gtk4::Align::Center);

    let focus_timer_btn = gtk4::Button::new();
    focus_timer_btn.add_css_class("nd-pill");
    focus_timer_btn.add_css_class("nd-icon-btn");
    focus_timer_btn.add_css_class("nd-telemetry-cell");
    focus_timer_btn.set_cursor_from_name(Some("pointer"));
    focus_timer_btn.set_visible(false);
    let focus_timer_box = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
    focus_timer_box.set_halign(gtk4::Align::Center);
    focus_timer_box.set_valign(gtk4::Align::Center);
    let focus_timer_icon = gtk4::Image::from_icon_name(resolve_first_available_icon(&[
        "alarm-symbolic",
        "preferences-system-time-symbolic",
    ]));
    focus_timer_icon.set_pixel_size(12);
    let focus_timer_label = gtk4::Label::new(None);
    focus_timer_label.add_css_class("nd-tabular");
    focus_timer_label.add_css_class("nd-telemetry-val");
    focus_timer_box.append(&focus_timer_icon);
    focus_timer_box.append(&focus_timer_label);
    focus_timer_btn.set_child(Some(&focus_timer_box));
    {
        let tx = ui_tx.clone();
        focus_timer_btn.connect_clicked(move |_| {
            let _ = tx.send(UiEvent::Surface {
                surface: ShellSurface::QuickDeck,
                action: SurfaceAction::Toggle,
            });
        });
    }
    let focus_timer_badge: Rc<RefCell<Option<FocusTimerRailBadge>>> = Rc::new(RefCell::new(None));

    let mpris_btn = gtk4::Button::new();
    mpris_btn.add_css_class("nd-rail-media-pill");
    mpris_btn.set_cursor_from_name(Some("pointer"));
    mpris_btn.set_visible(false);
    let mpris_inner = gtk4::Box::new(gtk4::Orientation::Horizontal, 5);
    mpris_inner.set_halign(gtk4::Align::Center);
    mpris_inner.set_valign(gtk4::Align::Center);
    let mpris_icon = gtk4::Image::from_icon_name("audio-x-generic-symbolic");
    mpris_icon.set_pixel_size(14);
    let mpris_title_label = gtk4::Label::new(None);
    mpris_title_label.add_css_class("nd-caption");
    mpris_title_label.add_css_class("nd-user-content");
    mpris_title_label.set_ellipsize(pango::EllipsizeMode::End);
    mpris_title_label.set_single_line_mode(true);
    mpris_title_label.set_max_width_chars(14);
    mpris_title_label.set_visible(false);
    mpris_inner.append(&mpris_icon);
    mpris_inner.append(&mpris_title_label);
    mpris_btn.set_child(Some(&mpris_inner));
    {
        let tx = ui_tx.clone();
        mpris_btn.connect_clicked(move |_| {
            let _ = tx.send(UiEvent::DynamicIslandRailClick);
        });
    }
    {
        let tx = ui_tx.clone();
        let mid = gtk4::GestureClick::new();
        mid.set_button(2);
        mid.connect_released(move |_, _, _, _| {
            let _ = tx.send(UiEvent::MediaControl(MediaCommand::PlayPause));
        });
        mpris_btn.add_controller(mid);
    }
    {
        let motion = gtk4::EventControllerMotion::new();
        let tx_enter = ui_tx.clone();
        motion.connect_enter(move |_, _, _| {
            let _ = tx_enter.send(UiEvent::DynamicIslandRailHover(true));
        });
        let tx_leave = ui_tx.clone();
        motion.connect_leave(move |_| {
            let _ = tx_leave.send(UiEvent::DynamicIslandRailHover(false));
        });
        mpris_btn.add_controller(motion);
    }

    let perf_mode_badge =
        gtk4::Image::from_icon_name(perf_mode_icon_name(model.snapshot.perf_mode));
    perf_mode_badge.set_pixel_size(16);
    perf_mode_badge.set_visible(false);

    let dnd_dot = gtk4::Image::from_icon_name("notifications-disabled-symbolic");
    dnd_dot.add_css_class("nd-badge-warn");
    dnd_dot.set_pixel_size(12);
    dnd_dot.set_visible(false);

    let mic_muted_dot = gtk4::Image::from_icon_name("microphone-disabled-symbolic");
    mic_muted_dot.add_css_class("error");
    mic_muted_dot.set_pixel_size(12);
    mic_muted_dot.set_visible(false);

    let awake_dot = gtk4::Image::from_icon_name("weather-clear-symbolic");
    awake_dot.set_pixel_size(12);
    awake_dot.set_visible(false);

    let custom_capsules_box = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
    custom_capsules_box.add_css_class("nd-rail-custom-capsules");
    custom_capsules_box.set_halign(gtk4::Align::Center);
    custom_capsules_box.set_valign(gtk4::Align::Center);
    custom_capsules_box.set_visible(false);

    activity_capsule.append(&focus_timer_btn);
    activity_capsule.append(&mpris_btn);
    activity_capsule.append(&perf_mode_badge);
    activity_capsule.append(&dnd_dot);
    activity_capsule.append(&mic_muted_dot);
    activity_capsule.append(&awake_dot);
    activity_capsule.append(&custom_capsules_box);
    activity_capsule.set_visible(false);

    CenterZoneSection {
        clock_btn,
        clock_box,
        clock_hh_label,
        clock_mm_label,
        clock_day_label,
        clock_inline_label,
        record_pill_btn,
        cast_pill_btn,
        recording_state,
        activity_capsule,
        focus_timer_btn,
        focus_timer_box,
        focus_timer_icon,
        focus_timer_label,
        focus_timer_badge,
        mpris_btn,
        mpris_icon,
        mpris_title_label,
        perf_mode_badge,
        dnd_dot,
        mic_muted_dot,
        awake_dot,
        custom_capsules_box,
        last_capsules: RefCell::new(Vec::new()),
        capsule_sig: Cell::new(0),
        last_dnd_visible: Rc::new(Cell::new(false)),
        last_mic_muted_visible: Rc::new(Cell::new(false)),
        last_awake_visible: Rc::new(Cell::new(false)),
        last_perf_visible: Rc::new(Cell::new(false)),
        last_mpris_visible: Rc::new(Cell::new(false)),
        last_focus_timer_visible: Rc::new(Cell::new(false)),
        last_custom_capsules_visible: Rc::new(Cell::new(false)),
    }
}

/// Build the End-Zone Quick Controls Pod and System Actions Pod.
pub(super) fn build_controls_and_actions(
    model: &ShellModel,
    ui_tx: &UnboundedSender<UiEvent>,
) -> ControlsAndActionsSection {
    let controls_pod = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    controls_pod.add_css_class("nd-controls-pod");
    controls_pod.set_halign(gtk4::Align::Center);
    controls_pod.set_valign(gtk4::Align::Center);

    let volume_state = Rc::new(Cell::new((
        model.snapshot.audio_volume_percent,
        model.audio.overamp_enabled,
    )));
    let brightness_state = Rc::new(Cell::new((
        model.snapshot.brightness_percent,
        model.brightness_available,
    )));

    // Volume button
    let vol_btn = gtk4::Button::new();
    vol_btn.add_css_class("nd-icon-btn");
    vol_btn.set_cursor_from_name(Some("pointer"));
    let vol_icon = gtk4::Image::from_icon_name("audio-volume-high-symbolic");
    vol_icon.set_pixel_size(16);
    vol_btn.set_child(Some(&vol_icon));
    {
        let tx = ui_tx.clone();
        vol_btn.connect_clicked(move |_| {
            let _ = tx.send(UiEvent::OpenQuickDeck(QuickDeckSection::Audio));
        });
    }
    {
        let tx = ui_tx.clone();
        let mid = gtk4::GestureClick::new();
        mid.set_button(2);
        mid.connect_released(move |_, _, _, _| {
            let _ = tx.send(UiEvent::ToggleMute);
        });
        vol_btn.add_controller(mid);
    }
    {
        let tx = ui_tx.clone();
        let vol_state = Rc::clone(&volume_state);
        // `DISCRETE` coalesces smooth trackpad & hi-res mouse wheel increments into crisp wheel
        // notches so volume never rockets 0 -> 100% in a single gesture.
        let scroll = gtk4::EventControllerScroll::new(
            gtk4::EventControllerScrollFlags::VERTICAL
                | gtk4::EventControllerScrollFlags::DISCRETE,
        );
        scroll.connect_scroll(move |_, _dx, dy| {
            let (cur_vol, overamp) = vol_state.get();
            if let Some((next_vol, delta)) = resolve_volume_scroll_step(dy, cur_vol, overamp) {
                vol_state.set((next_vol, overamp));
                let _ = tx.send(UiEvent::StepVolume(delta));
                return glib::Propagation::Stop;
            }
            if dy.abs() >= 0.05 {
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        vol_btn.add_controller(scroll);
    }
    controls_pod.append(&vol_btn);

    // Network status button (avoids breeze-dark 16px `network-wired-symbolic` -> `network-vpn` shield symlink)
    let net_btn = gtk4::Button::new();
    net_btn.add_css_class("nd-icon-btn");
    net_btn.set_cursor_from_name(Some("pointer"));
    let net_icon = gtk4::Image::from_icon_name(resolve_first_available_icon(&[
        "network-wired-activated-symbolic",
        "network-wireless-signal-excellent-symbolic",
        "network-wireless-symbolic",
    ]));
    net_icon.set_pixel_size(16);
    net_btn.set_child(Some(&net_icon));
    {
        let tx = ui_tx.clone();
        net_btn.connect_clicked(move |_| {
            let _ = tx.send(UiEvent::OpenQuickDeck(QuickDeckSection::Wifi));
        });
    }
    controls_pod.append(&net_btn);

    // Dedicated Bluetooth status button
    let bt_btn = gtk4::Button::new();
    bt_btn.add_css_class("nd-icon-btn");
    bt_btn.set_cursor_from_name(Some("pointer"));
    let bt_icon = gtk4::Image::from_icon_name(resolve_first_available_icon(&[
        "network-bluetooth-symbolic",
        "network-bluetooth-activated-symbolic",
        "bluetooth-active-symbolic",
    ]));
    bt_icon.set_pixel_size(16);
    bt_btn.set_child(Some(&bt_icon));
    {
        let tx = ui_tx.clone();
        bt_btn.connect_clicked(move |_| {
            let _ = tx.send(UiEvent::OpenQuickDeck(QuickDeckSection::Bluetooth));
        });
    }
    controls_pod.append(&bt_btn);

    // Glanceable wireless peripheral battery pill (auto-visible only when devices exist)
    let wireless_batt_btn = gtk4::Button::new();
    wireless_batt_btn.add_css_class("nd-icon-btn");
    wireless_batt_btn.add_css_class("nd-telemetry-cell");
    wireless_batt_btn.set_cursor_from_name(Some("pointer"));
    wireless_batt_btn.set_visible(false);
    let wireless_batt_box = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
    wireless_batt_box.set_halign(gtk4::Align::Center);
    wireless_batt_box.set_valign(gtk4::Align::Center);
    let wireless_batt_icon = gtk4::Image::from_icon_name("input-mouse-symbolic");
    wireless_batt_icon.set_pixel_size(16);
    let wireless_batt_label = gtk4::Label::new(None);
    wireless_batt_label.add_css_class("nd-tabular");
    wireless_batt_label.add_css_class("nd-telemetry-val");
    wireless_batt_box.append(&wireless_batt_icon);
    wireless_batt_box.append(&wireless_batt_label);
    wireless_batt_btn.set_child(Some(&wireless_batt_box));
    {
        let tx = ui_tx.clone();
        wireless_batt_btn.connect_clicked(move |_| {
            let _ = tx.send(UiEvent::OpenQuickDeck(QuickDeckSection::None));
            let _ = tx.send(UiEvent::RefreshWirelessBatteries);
        });
    }
    {
        let tx = ui_tx.clone();
        let right = gtk4::GestureClick::new();
        right.set_button(3);
        right.connect_released(move |_, _, _, _| {
            let _ = tx.send(UiEvent::OpenStudioCard {
                tab: niridesk_ipc::StudioTab::PerformanceGaming,
                card_id: "perf-wireless-battery".to_string(),
            });
        });
        wireless_batt_btn.add_controller(right);
    }
    controls_pod.append(&wireless_batt_btn);

    // Perf mode quick cycle button (symbolic icon: leaf / gauge / rocket / gamepad)
    let perf_btn = gtk4::Button::new();
    perf_btn.add_css_class("nd-icon-btn");
    perf_btn.set_cursor_from_name(Some("pointer"));
    let perf_icon = gtk4::Image::from_icon_name(perf_mode_icon_name(model.snapshot.perf_mode));
    perf_icon.set_pixel_size(16);
    perf_btn.set_child(Some(&perf_icon));
    {
        let tx = ui_tx.clone();
        perf_btn.connect_clicked(move |_| {
            let _ = tx.send(UiEvent::CyclePerfMode);
        });
    }
    controls_pod.append(&perf_btn);

    // Notification Bell + Unread counter badge
    let notif_btn = gtk4::Button::new();
    notif_btn.add_css_class("nd-icon-btn");
    notif_btn.set_cursor_from_name(Some("pointer"));
    let notif_box = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    notif_box.set_halign(gtk4::Align::Center);
    notif_box.set_valign(gtk4::Align::Center);
    let notif_icon = gtk4::Image::from_icon_name(notification_bell_icon_name(false));
    notif_icon.set_pixel_size(16);
    let notif_badge_label = gtk4::Label::new(Some("0"));
    notif_badge_label.add_css_class("nd-badge-unread");
    notif_badge_label.add_css_class("nd-tabular");
    notif_badge_label.set_visible(false);
    notif_box.append(&notif_icon);
    notif_box.append(&notif_badge_label);
    notif_btn.set_child(Some(&notif_box));
    {
        let tx = ui_tx.clone();
        notif_btn.connect_clicked(move |_| {
            let _ = tx.send(UiEvent::Surface {
                surface: ShellSurface::Notifications,
                action: SurfaceAction::Toggle,
            });
        });
    }
    {
        let tx = ui_tx.clone();
        let mid = gtk4::GestureClick::new();
        mid.set_button(2);
        mid.connect_released(move |_, _, _, _| {
            let _ = tx.send(UiEvent::ToggleDnd);
        });
        notif_btn.add_controller(mid);
    }
    controls_pod.append(&notif_btn);

    let actions_pod = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    actions_pod.add_css_class("nd-actions-pod");
    actions_pod.set_halign(gtk4::Align::Center);
    actions_pod.set_valign(gtk4::Align::Center);

    // Native AI Assistant Drawer trigger (`Mod+A`) with bundled symbolic robot vector icon
    let ai_icon = gtk4::Image::new();
    ai_icon.set_pixel_size(16);
    if let Some(tex) = build_tinted_ai_robot_texture(model.theme.roles.ink) {
        ai_icon.set_paintable(Some(&tex));
    }
    let ai_btn = gtk4::Button::new();
    ai_btn.add_css_class("nd-icon-btn");
    ai_btn.set_cursor_from_name(Some("pointer"));
    ai_btn.set_child(Some(&ai_icon));
    {
        let tx = ui_tx.clone();
        ai_btn.connect_clicked(move |_| {
            let _ = tx.send(UiEvent::Surface {
                surface: ShellSurface::AiDrawer,
                action: SurfaceAction::Toggle,
            });
        });
    }
    actions_pod.append(&ai_btn);

    // Quick Control Deck trigger (bundled dual-slider icon; left-click Deck, right-click Power Menu,
    // scroll ±5% brightness when available)
    let deck_icon = gtk4::Image::new();
    deck_icon.set_pixel_size(16);
    if let Some(tex) = build_tinted_deck_sliders_texture(model.theme.roles.ink) {
        deck_icon.set_paintable(Some(&tex));
    }
    let deck_btn = gtk4::Button::new();
    deck_btn.add_css_class("nd-icon-btn");
    deck_btn.set_cursor_from_name(Some("pointer"));
    deck_btn.set_child(Some(&deck_icon));
    {
        let tx = ui_tx.clone();
        deck_btn.connect_clicked(move |_| {
            let _ = tx.send(UiEvent::Surface {
                surface: ShellSurface::QuickDeck,
                action: SurfaceAction::Toggle,
            });
        });
    }
    {
        let tx = ui_tx.clone();
        let right = gtk4::GestureClick::new();
        right.set_button(3);
        right.connect_released(move |_, _, _, _| {
            let _ = tx.send(UiEvent::Surface {
                surface: ShellSurface::PowerMenu,
                action: SurfaceAction::Toggle,
            });
        });
        deck_btn.add_controller(right);
    }
    {
        let tx = ui_tx.clone();
        let bright_state = Rc::clone(&brightness_state);
        let scroll = gtk4::EventControllerScroll::new(
            gtk4::EventControllerScrollFlags::VERTICAL
                | gtk4::EventControllerScrollFlags::DISCRETE,
        );
        scroll.connect_scroll(move |_, _dx, dy| {
            let (cur_b, available) = bright_state.get();
            if let Some((next_b, delta)) = resolve_brightness_scroll_step(dy, cur_b, available) {
                bright_state.set((next_b, available));
                let _ = tx.send(UiEvent::StepBrightness(delta));
                return glib::Propagation::Stop;
            }
            if available && dy.abs() >= 0.05 {
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        deck_btn.add_controller(scroll);
    }
    actions_pod.append(&deck_btn);

    ControlsAndActionsSection {
        controls_pod,
        actions_pod,
        vol_btn,
        vol_icon,
        volume_state,
        brightness_state,
        net_btn,
        net_icon,
        bt_btn,
        bt_icon,
        wireless_batt_btn,
        wireless_batt_box,
        wireless_batt_icon,
        wireless_batt_label,
        perf_btn,
        perf_icon,
        notif_btn,
        notif_box,
        notif_badge_label,
        notif_icon,
        ai_btn,
        ai_icon,
        deck_btn,
        deck_icon,
        last_control_order: RefCell::new(RailControlSlot::CANONICAL.to_vec()),
        bundled_icon_tint: Cell::new(None),
    }
}

impl CenterZoneSection {
    /// Refresh tabular clock using the user's configured [`RailClockFormat`] and lunar toggle.
    pub fn refresh_clock(
        &self,
        loc: UiLocale,
        horizontal: bool,
        clock_format: RailClockFormat,
        show_lunar: bool,
    ) {
        let (y, m, d, dow, hh, mm) = local_clock_parts();
        let formatted = format_rail_clock(y, m, d, dow, hh, mm, loc, clock_format, show_lunar);

        self.clock_hh_label.set_text(&formatted.stacked_hh);
        self.clock_mm_label.set_text(&formatted.stacked_mm);
        if let Some(ref sub) = formatted.stacked_sub {
            self.clock_day_label.set_text(sub);
            self.clock_day_label.set_visible(!horizontal);
        } else {
            self.clock_day_label.set_visible(false);
        }
        self.clock_inline_label.set_text(&formatted.inline_text);

        self.clock_hh_label.set_visible(!horizontal);
        self.clock_mm_label.set_visible(!horizontal);
        self.clock_inline_label.set_visible(horizontal);

        let clock_tip = match loc {
            UiLocale::ZhCn => format!("{} · 通知与日历 (Mod+N)", formatted.tooltip_date),
            UiLocale::EnUs => format!(
                "{} · Notifications & Calendar (Mod+N)",
                formatted.tooltip_date
            ),
        };
        self.clock_day_label.set_tooltip_text(None);
        self.clock_inline_label.set_tooltip_text(None);
        set_accessible_tooltip(&self.clock_btn, &clock_tip);
    }

    /// Synchronize evaluated zero-script declarative status capsules inside the Activity Capsule.
    pub fn sync_custom_capsules(&self, model: &ShellModel, horizontal: bool) {
        let caps = &model.evaluated_rail_capsules;
        let same_orient = (self.custom_capsules_box.orientation() == gtk4::Orientation::Horizontal)
            == horizontal;
        if same_orient && *self.last_capsules.borrow() == *caps {
            return;
        }
        *self.last_capsules.borrow_mut() = caps.clone();
        self.custom_capsules_box.set_orientation(if horizontal {
            gtk4::Orientation::Horizontal
        } else {
            gtk4::Orientation::Vertical
        });
        while let Some(child) = self.custom_capsules_box.first_child() {
            self.custom_capsules_box.remove(&child);
        }
        for cap in caps.iter().take(4) {
            let txt = if horizontal {
                cap.text.clone()
            } else {
                cap.text.chars().take(3).collect()
            };
            let lbl = gtk4::Label::new(Some(&txt));
            lbl.add_css_class("nd-pill");
            lbl.add_css_class("nd-tabular");
            lbl.add_css_class("nd-user-content");
            lbl.set_single_line_mode(true);
            if cap.warn {
                lbl.add_css_class("nd-badge-warn");
            }
            lbl.set_tooltip_text(Some(&cap.tooltip));
            self.custom_capsules_box.append(&lbl);
        }
        let has_any = !caps.is_empty();
        self.custom_capsules_box.set_visible(has_any);
        self.last_custom_capsules_visible.set(has_any);
        self.update_capsule_visibility();
    }

    pub fn is_inline_clock_visible(&self) -> bool {
        self.clock_inline_label.property::<bool>("visible")
            && !self.clock_hh_label.property::<bool>("visible")
    }

    pub fn sync_recording_pill(&self, model: &ShellModel, horizontal: bool, rail_w: i32) {
        let loc = model.locale();
        self.recording_state
            .set((model.snapshot.recording_active, model.recording_elapsed_ms));
        render_recording_pill(
            &self.record_pill_btn,
            model.snapshot.recording_active,
            model.recording_elapsed_ms,
            horizontal,
            rail_w,
            loc,
        );
    }

    pub fn sync_cast_pill(&self, model: &ShellModel, horizontal: bool, rail_w: i32) {
        let loc = model.locale();
        let count = model.niri.casts.len();
        if count == 0 {
            let hidden_lbl = tr(loc, "投屏", "CAST");
            if self.cast_pill_btn.label().as_deref() != Some(hidden_lbl) {
                self.cast_pill_btn.set_label(hidden_lbl);
            }
            if self.cast_pill_btn.is_visible() {
                self.cast_pill_btn.set_visible(false);
            }
            return;
        }
        let is_dynamic = model.niri.has_dynamic_cast();
        let dims = RailCellDims::for_rail(rail_w);
        if horizontal {
            let label = match loc {
                UiLocale::ZhCn => {
                    if is_dynamic {
                        format!("动态投屏 {count}")
                    } else {
                        format!("投屏 {count}")
                    }
                }
                UiLocale::EnUs => {
                    if is_dynamic {
                        format!("DYN {count}")
                    } else {
                        format!("CAST {count}")
                    }
                }
            };
            self.cast_pill_btn.set_label(&label);
            self.cast_pill_btn.set_size_request(-1, dims.pod_btn_dim);
        } else {
            self.cast_pill_btn.set_label(&count.min(9).to_string());
            self.cast_pill_btn
                .set_size_request(dims.compact_record_dim, dims.compact_record_dim.min(28));
        }
        let tip = match (loc, is_dynamic) {
            (UiLocale::ZhCn, true) => {
                format!("{count} 路活跃投屏（含动态目标）· 点击管理或切换目标")
            }
            (UiLocale::ZhCn, false) => {
                format!("{count} 路活跃投屏（固定目标）· 点击查看或停止")
            }
            (UiLocale::EnUs, true) => {
                format!("{count} active cast(s) (dynamic) · Click to switch target")
            }
            (UiLocale::EnUs, false) => {
                format!("{count} active cast(s) (fixed) · Click to inspect or stop")
            }
        };
        set_accessible_tooltip(&self.cast_pill_btn, &tip);
        self.cast_pill_btn.set_visible(true);
    }

    /// Fast `O(1)` update of just the DND micro-status indicator inside the Activity Capsule.
    pub fn sync_dnd_indicator(&self, dnd_enabled: bool, loc: UiLocale) {
        if self.last_dnd_visible.get() == dnd_enabled
            && self.dnd_dot.tooltip_text().is_some()
        {
            return;
        }
        self.last_dnd_visible.set(dnd_enabled);
        self.capsule_sig.set(0); // Force full capsule resync on next `sync_activity_capsule`
        set_accessible_tooltip(
            &self.dnd_dot,
            tr(loc, "勿扰模式已开启", "Do Not Disturb Enabled"),
        );
        self.dnd_dot.set_visible(dnd_enabled);
        self.update_capsule_visibility();
    }

    fn update_capsule_visibility(&self) {
        let any = self.last_focus_timer_visible.get()
            || self.last_mpris_visible.get()
            || self.last_perf_visible.get()
            || self.last_dnd_visible.get()
            || self.last_mic_muted_visible.get()
            || self.last_awake_visible.get()
            || self.last_custom_capsules_visible.get();
        self.activity_capsule.set_visible(any);
    }

    /// Update the ambient Focus Timer pill from an explicit badge (`None` hides cleanly).
    #[cfg(test)]
    pub fn sync_focus_timer_badge(
        &self,
        badge: Option<&FocusTimerRailBadge>,
        horizontal: bool,
        rail_w: i32,
        loc: UiLocale,
    ) {
        *self.focus_timer_badge.borrow_mut() = badge.filter(|b| b.running).cloned();
        apply_focus_timer_badge_widgets(
            badge,
            horizontal,
            rail_w,
            loc,
            &self.focus_timer_btn,
            &self.focus_timer_box,
            &self.focus_timer_icon,
            &self.focus_timer_label,
            &self.last_focus_timer_visible,
            &self.activity_capsule,
            &self.last_mpris_visible,
            &self.last_perf_visible,
            &self.last_dnd_visible,
            &self.last_mic_muted_visible,
            &self.last_awake_visible,
        );
    }

    /// Re-render the cached Focus Timer pill after a locale, width, or 4-edge orientation change.
    pub fn sync_focus_timer_from_cache(&self, horizontal: bool, rail_w: i32, loc: UiLocale) {
        let cached = self.focus_timer_badge.borrow().clone();
        apply_focus_timer_badge_widgets(
            cached.as_ref(),
            horizontal,
            rail_w,
            loc,
            &self.focus_timer_btn,
            &self.focus_timer_box,
            &self.focus_timer_icon,
            &self.focus_timer_label,
            &self.last_focus_timer_visible,
            &self.activity_capsule,
            &self.last_mpris_visible,
            &self.last_perf_visible,
            &self.last_dnd_visible,
            &self.last_mic_muted_visible,
            &self.last_awake_visible,
        );
    }

    /// Build a self-contained main-thread subscription callback for `focus_timer::subscribe_rail_badge`.
    pub(super) fn make_focus_timer_listener(
        &self,
        host: RailIslandHost,
        current_edge: Rc<Cell<DockEdge>>,
        current_rail_w: Rc<Cell<i32>>,
        locale: Rc<Cell<UiLocale>>,
    ) -> RailBadgeCallback {
        let badge_slot = Rc::clone(&self.focus_timer_badge);
        let btn = self.focus_timer_btn.clone();
        let inner = self.focus_timer_box.clone();
        let icon = self.focus_timer_icon.clone();
        let label = self.focus_timer_label.clone();
        let last_focus = Rc::clone(&self.last_focus_timer_visible);
        let capsule = self.activity_capsule.clone();
        let last_mpris = Rc::clone(&self.last_mpris_visible);
        let last_perf = Rc::clone(&self.last_perf_visible);
        let last_dnd = Rc::clone(&self.last_dnd_visible);
        let last_mic = Rc::clone(&self.last_mic_muted_visible);
        let last_awake = Rc::clone(&self.last_awake_visible);

        Rc::new(move |badge: Option<FocusTimerRailBadge>| {
            let prev_vis = last_focus.get();
            *badge_slot.borrow_mut() = badge.as_ref().filter(|b| b.running).cloned();
            apply_focus_timer_badge_widgets(
                badge.as_ref(),
                current_edge.get().is_horizontal(),
                current_rail_w.get(),
                locale.get(),
                &btn,
                &inner,
                &icon,
                &label,
                &last_focus,
                &capsule,
                &last_mpris,
                &last_perf,
                &last_dnd,
                &last_mic,
                &last_awake,
            );
            if prev_vis != last_focus.get() {
                host.sync_dynamic_offsets();
            }
        })
    }

    pub fn sync_activity_capsule(&self, model: &ShellModel, loc: UiLocale, horizontal: bool) {
        let mpris_playing = model
            .mpris
            .as_ref()
            .is_some_and(|t| t.status == MprisPlaybackStatus::Playing);
        let show_media_cfg = model.rail_layout.show_media_capsule;
        let show_dots_cfg = model.rail_layout.show_activity_dots;
        // Keep the Dynamic Island media pill visible for Playing, Paused, AND Stopped players
        // so paused or just-finished tracks can still be resumed or skipped previous/next.
        let mpris_visible = show_media_cfg && model.mpris.is_some();
        let island_open = model
            .snapshot
            .open_surfaces
            .iter()
            .any(|s| s == "niridesk-island");
        let (mpris_title, mpris_artist) = model.mpris.as_ref().map_or(("", ""), |t| {
            let title = if t.title.trim().is_empty() {
                t.player_identity.trim()
            } else {
                t.title.trim()
            };
            (title, t.artist.trim())
        });
        let dnd_enabled = show_dots_cfg && model.snapshot.dnd_enabled;
        let mic_muted = show_dots_cfg && model.snapshot.mic_muted;
        let idle_inhibited = show_dots_cfg && model.snapshot.idle_inhibited;

        let mut sig = compute_activity_capsule_sig(
            loc,
            dnd_enabled,
            mic_muted,
            idle_inhibited,
            model.snapshot.perf_mode,
            mpris_visible,
            mpris_playing,
            mpris_title,
            mpris_artist,
        );
        sig ^= (u64::from(horizontal) << 62)
            ^ (u64::from(island_open) << 61)
            ^ (u64::from(show_media_cfg) << 60)
            ^ (u64::from(show_dots_cfg) << 59);
        if self.capsule_sig.get() == sig {
            return;
        }
        self.capsule_sig.set(sig);

        set_accessible_tooltip(
            &self.dnd_dot,
            tr(loc, "勿扰模式已开启", "Do Not Disturb Enabled"),
        );
        set_accessible_tooltip(
            &self.mic_muted_dot,
            tr(loc, "麦克风已静音", "Microphone Muted"),
        );
        set_accessible_tooltip(
            &self.awake_dot,
            tr(loc, "常亮防休眠已开启", "Stay Awake Enabled"),
        );

        let icon_name = match model.mpris.as_ref().map(|t| t.status) {
            Some(MprisPlaybackStatus::Playing) => "audio-x-generic-symbolic",
            Some(MprisPlaybackStatus::Paused) => "media-playback-pause-symbolic",
            Some(MprisPlaybackStatus::Stopped) | None => "media-playback-start-symbolic",
        };
        self.mpris_icon.set_icon_name(Some(icon_name));
        self.mpris_title_label.set_text(mpris_title);
        self.mpris_title_label
            .set_visible(horizontal && mpris_visible && !mpris_title.is_empty());
        if mpris_playing || island_open {
            self.mpris_btn.add_css_class("active");
        } else {
            self.mpris_btn.remove_css_class("active");
        }
        self.mpris_btn.set_visible(mpris_visible);
        let mpris_tip = if let Some(ref track) = model.mpris {
            let summary = if track.artist.trim().is_empty() {
                mpris_title.to_string()
            } else {
                format!("{mpris_title} — {}", track.artist.trim())
            };
            match loc {
                UiLocale::ZhCn => format!("{summary}（点击或悬停展开灵动岛 · 中键播放暂停）"),
                UiLocale::EnUs => {
                    format!("{summary} (Click or hover to expand Dynamic Island · Middle-click play/pause)")
                }
            }
        } else {
            tr(loc, "媒体灵动岛", "Media Dynamic Island").to_string()
        };
        set_accessible_tooltip(&self.mpris_btn, &mpris_tip);

        let show_perf_badge = show_dots_cfg
            && matches!(
                model.snapshot.perf_mode,
                PerfMode::Performance | PerfMode::Gaming
            );
        self.perf_mode_badge
            .set_icon_name(Some(perf_mode_icon_name(model.snapshot.perf_mode)));
        self.perf_mode_badge
            .set_tooltip_text(Some(model.snapshot.perf_mode.label(loc)));
        self.perf_mode_badge.set_visible(show_perf_badge);
        self.dnd_dot.set_visible(dnd_enabled);
        self.mic_muted_dot.set_visible(mic_muted);
        self.awake_dot.set_visible(idle_inhibited);

        self.last_mpris_visible.set(mpris_visible);
        self.last_perf_visible.set(show_perf_badge);
        self.last_dnd_visible.set(dnd_enabled);
        self.last_mic_muted_visible.set(mic_muted);
        self.last_awake_visible.set(idle_inhibited);
        self.update_capsule_visibility();
    }
}

impl ControlsAndActionsSection {
    /// Fast `O(1)` update of the notification unread counter & DND icon during high-rate D-Bus bursts.
    pub fn sync_notification_badge(&self, unread: u32, dnd_enabled: bool) {
        self.notif_icon
            .set_icon_name(Some(notification_bell_icon_name(dnd_enabled)));
        if unread > 0 {
            let txt = if unread > 99 {
                "99+".to_string()
            } else {
                unread.to_string()
            };
            self.notif_badge_label.set_text(&txt);
            self.notif_badge_label.set_visible(true);
        } else {
            self.notif_badge_label.set_visible(false);
        }
    }

    /// Update the glanceable `Spatial Rail` wireless peripheral battery pill from `model`.
    pub fn sync_wireless_batteries(&self, model: &ShellModel) {
        if !model.rail_layout.show_wireless_battery {
            self.wireless_batt_btn.set_visible(false);
            self.wireless_batt_btn.set_tooltip_text(None);
            return;
        }
        let loc = model.locale();
        for cls in ["warn", "hot", "destructive"] {
            self.wireless_batt_btn.remove_css_class(cls);
        }
        for cls in ["nd-badge-warn", "error"] {
            self.wireless_batt_icon.remove_css_class(cls);
            self.wireless_batt_label.remove_css_class(cls);
        }

        let Some(summary) =
            summarize_rail_wireless_battery(&model.wireless_batteries.devices, loc)
        else {
            self.wireless_batt_btn.set_visible(false);
            self.wireless_batt_btn.set_tooltip_text(None);
            return;
        };

        let icon_name =
            resolve_first_available_icon(&[summary.icon_name, "battery-good-symbolic"]);
        self.wireless_batt_icon.set_icon_name(Some(icon_name));
        self.wireless_batt_label.set_text(&summary.label_text);
        match summary.severity {
            WirelessPillSeverity::Normal => {}
            WirelessPillSeverity::Warning | WirelessPillSeverity::PermissionNeeded => {
                self.wireless_batt_btn.add_css_class("warn");
                self.wireless_batt_icon.add_css_class("nd-badge-warn");
                self.wireless_batt_label.add_css_class("nd-badge-warn");
            }
            WirelessPillSeverity::Critical => {
                self.wireless_batt_btn.add_css_class("hot");
                self.wireless_batt_btn.add_css_class("destructive");
                self.wireless_batt_icon.add_css_class("error");
                self.wireless_batt_label.add_css_class("error");
            }
        }
        set_accessible_tooltip(&self.wireless_batt_btn, &summary.tooltip);
        self.wireless_batt_btn.set_visible(true);
    }

    /// Retint the bundled symbolic AI Robot and Quick Deck icons when theme ink/open state changes.
    pub fn sync_bundled_icons(&self, model: &ShellModel) {
        let r = &model.theme.roles;
        let ai_open = model
            .snapshot
            .open_surfaces
            .iter()
            .any(|s| s == "niridesk-ai");
        let deck_open = model
            .snapshot
            .open_surfaces
            .iter()
            .any(|s| s == "niridesk-deck");
        let key = BundledIconTintKey {
            ink: (r.ink.r, r.ink.g, r.ink.b),
            accent: (r.accent.r, r.accent.g, r.accent.b),
            ai_open,
            deck_open,
        };
        if self.bundled_icon_tint.replace(Some(key)) == Some(key) {
            return;
        }
        let ai_tint = if ai_open { r.accent } else { r.ink };
        let deck_tint = if deck_open { r.accent } else { r.ink };
        if let Some(tex) = build_tinted_ai_robot_texture(ai_tint) {
            self.ai_icon.set_paintable(Some(&tex));
        }
        if let Some(tex) = build_tinted_deck_sliders_texture(deck_tint) {
            self.deck_icon.set_paintable(Some(&tex));
        }
    }

    /// Synchronize Volume, Network, Bluetooth, Wireless Battery, Perf Mode, Notifications,
    /// and AI / Deck action buttons from `model`.
    pub fn sync_from_model(&self, model: &ShellModel, loc: UiLocale) {
        self.brightness_state.set((
            model.snapshot.brightness_percent,
            model.brightness_available,
        ));
        self.sync_bundled_icons(model);
        self.sync_action_tooltips(model, loc);
        self.sync_volume_pill(model, loc);
        self.sync_network_pill(model, loc);
        self.sync_bluetooth_pill(model, loc);
        self.sync_wireless_batteries(model);
        self.sync_perf_pill(model, loc);
        self.sync_notification_badge(
            model.snapshot.unread_notifications,
            model.snapshot.dnd_enabled,
        );
        self.perf_btn.set_visible(model.rail_layout.show_perf_button);
        self.ai_btn.set_visible(model.rail_layout.show_ai_button);
        self.sync_control_order(&model.rail_layout.end_controls_order);
    }

    fn sync_control_order(&self, desired: &[RailControlSlot]) {
        if *self.last_control_order.borrow() == desired {
            return;
        }
        *self.last_control_order.borrow_mut() = desired.to_vec();
        let mut prev: Option<gtk4::Widget> = None;
        for slot in desired {
            let w: &gtk4::Widget = match slot {
                RailControlSlot::Volume => self.vol_btn.upcast_ref(),
                RailControlSlot::Network => self.net_btn.upcast_ref(),
                RailControlSlot::Bluetooth => self.bt_btn.upcast_ref(),
                RailControlSlot::WirelessBattery => self.wireless_batt_btn.upcast_ref(),
                RailControlSlot::PerfMode => self.perf_btn.upcast_ref(),
                RailControlSlot::Notifications => self.notif_btn.upcast_ref(),
            };
            self.controls_pod.reorder_child_after(w, prev.as_ref());
            prev = Some(w.clone());
        }
    }

    fn sync_action_tooltips(&self, model: &ShellModel, loc: UiLocale) {
        set_accessible_tooltip(
            &self.notif_btn,
            tr(
                loc,
                "通知中心 (Mod+N) · 中键切换勿扰",
                "Notification Center (Mod+N) · Middle-click DND",
            ),
        );
        set_accessible_tooltip(&self.ai_btn, tr(loc, "AI 智能助手 (Mod+A)", "AI Assistant (Mod+A)"));
        let deck_tip = if model.brightness_available {
            match loc {
                UiLocale::ZhCn => format!(
                    "快捷控制舱 · 亮度 {}% · 滚轮调节 · 右键电源菜单",
                    model.snapshot.brightness_percent
                ),
                UiLocale::EnUs => format!(
                    "Quick Control Deck · Brightness {}% · Scroll · Right-click Power",
                    model.snapshot.brightness_percent
                ),
            }
        } else {
            tr(
                loc,
                "快捷控制舱 · 右键电源菜单",
                "Quick Control Deck · Right-click Power",
            )
            .to_string()
        };
        set_accessible_tooltip(&self.deck_btn, &deck_tip);
    }

    fn sync_volume_pill(&self, model: &ShellModel, loc: UiLocale) {
        self.volume_state.set((
            model.snapshot.audio_volume_percent,
            model.audio.overamp_enabled,
        ));
        let vol_icon_name =
            if model.snapshot.audio_muted || model.snapshot.audio_volume_percent == 0 {
                "audio-volume-muted-symbolic"
            } else if model.snapshot.audio_volume_percent < 35 {
                "audio-volume-low-symbolic"
            } else if model.snapshot.audio_volume_percent < 75 {
                "audio-volume-medium-symbolic"
            } else {
                "audio-volume-high-symbolic"
            };
        self.vol_icon.set_icon_name(Some(vol_icon_name));
        let vol_tip = match loc {
            UiLocale::ZhCn => format!(
                "音量 {}%{} · 滚轮调节 · 中键静音",
                model.snapshot.audio_volume_percent,
                if model.snapshot.audio_muted {
                    "（静音）"
                } else {
                    ""
                }
            ),
            UiLocale::EnUs => format!(
                "Volume {}%{} · Scroll to adjust · Middle-click mute",
                model.snapshot.audio_volume_percent,
                if model.snapshot.audio_muted {
                    " (Muted)"
                } else {
                    ""
                }
            ),
        };
        set_accessible_tooltip(&self.vol_btn, &vol_tip);
    }

    fn sync_network_pill(&self, model: &ShellModel, loc: UiLocale) {
        // Explicit `network-wired-activated-symbolic` avoids breeze-dark 16px `network-vpn` symlink.
        let (net_candidates, net_tip): (&[&str], String) = match &model.network_status {
            Some(st) if !st.connected => (
                &[
                    "network-offline-symbolic",
                    "network-wired-unavailable-symbolic",
                ],
                tr(
                    loc,
                    "网络未连接 · 点击打开快捷控制舱",
                    "Network Disconnected · Click for Quick Deck",
                )
                .to_string(),
            ),
            Some(st)
                if st.primary_connection_type.contains("wireless")
                    || st.primary_connection_type.contains("wifi") =>
            {
                (
                    &[
                        "network-wireless-signal-excellent-symbolic",
                        "network-wireless-connected-100-symbolic",
                        "network-wireless-symbolic",
                    ],
                    tr(
                        loc,
                        "Wi-Fi 已连接 · 点击打开快捷控制舱",
                        "Wi-Fi Connected · Click for Quick Deck",
                    )
                    .to_string(),
                )
            }
            Some(st) if st.primary_connection_type.contains("ethernet") => (
                &[
                    "network-wired-activated-symbolic",
                    "network-wired",
                    "network-transmit-receive-symbolic",
                    "network-wireless-symbolic",
                ],
                tr(
                    loc,
                    "有线网络已连接 · 点击打开快捷控制舱",
                    "Ethernet Connected · Click for Quick Deck",
                )
                .to_string(),
            ),
            Some(st) if st.wifi_enabled => (
                &[
                    "network-wireless-signal-excellent-symbolic",
                    "network-wireless-connected-100-symbolic",
                    "network-wireless-symbolic",
                ],
                tr(
                    loc,
                    "无线网络就绪 · 点击打开快捷控制舱",
                    "Wi-Fi Ready · Click for Quick Deck",
                )
                .to_string(),
            ),
            _ => (
                &[
                    "network-wired-activated-symbolic",
                    "network-wired",
                    "network-transmit-receive-symbolic",
                    "network-wireless-symbolic",
                ],
                tr(
                    loc,
                    "有线网络 · 点击打开快捷控制舱",
                    "Wired Network · Click for Quick Deck",
                )
                .to_string(),
            ),
        };
        self.net_icon
            .set_icon_name(Some(resolve_first_available_icon(net_candidates)));
        set_accessible_tooltip(&self.net_btn, &net_tip);
    }

    fn sync_bluetooth_pill(&self, model: &ShellModel, loc: UiLocale) {
        let bt_powered = model
            .bluetooth
            .adapter
            .as_ref()
            .is_some_and(|a| a.powered);
        let bt_connected_count = model
            .bluetooth
            .devices
            .iter()
            .filter(|d| d.connected)
            .count();
        let (bt_candidates, bt_dim, bt_tip): (&[&str], bool, String) =
            if bt_powered && bt_connected_count > 0 {
                (
                    &[
                        "network-bluetooth-activated-symbolic",
                        "network-bluetooth-symbolic",
                        "bluetooth-active-symbolic",
                    ],
                    false,
                    match loc {
                        UiLocale::ZhCn => {
                            format!("蓝牙已连接（{bt_connected_count} 台）· 点击打开快捷控制舱")
                        }
                        UiLocale::EnUs => {
                            format!("Bluetooth Connected ({bt_connected_count}) · Click for Quick Deck")
                        }
                    },
                )
            } else if bt_powered {
                (
                    &[
                        "network-bluetooth-symbolic",
                        "network-bluetooth-activated-symbolic",
                        "bluetooth-active-symbolic",
                    ],
                    false,
                    tr(
                        loc,
                        "蓝牙已开启 · 点击打开快捷控制舱",
                        "Bluetooth On · Click for Quick Deck",
                    )
                    .to_string(),
                )
            } else {
                (
                    &[
                        "network-bluetooth-inactive-symbolic",
                        "network-bluetooth-symbolic",
                        "bluetooth-disabled-symbolic",
                    ],
                    true,
                    tr(
                        loc,
                        "蓝牙已关闭 · 点击打开快捷控制舱",
                        "Bluetooth Off · Click for Quick Deck",
                    )
                    .to_string(),
                )
            };
        self.bt_icon
            .set_icon_name(Some(resolve_first_available_icon(bt_candidates)));
        if bt_dim {
            self.bt_icon.add_css_class("dim");
        } else {
            self.bt_icon.remove_css_class("dim");
        }
        set_accessible_tooltip(&self.bt_btn, &bt_tip);
    }

    fn sync_perf_pill(&self, model: &ShellModel, loc: UiLocale) {
        self.perf_icon
            .set_icon_name(Some(perf_mode_icon_name(model.snapshot.perf_mode)));
        let perf_tip = match loc {
            UiLocale::ZhCn => format!(
                "性能档位：{}{} · 点击切换 (Mod+Ctrl+P)",
                model.snapshot.perf_mode.label(loc),
                if model.snapshot.perf_auto {
                    "（自动）"
                } else {
                    ""
                }
            ),
            UiLocale::EnUs => format!(
                "Performance: {}{} · Click to cycle (Mod+Ctrl+P)",
                model.snapshot.perf_mode.label(loc),
                if model.snapshot.perf_auto {
                    " (Auto)"
                } else {
                    ""
                }
            ),
        };
        set_accessible_tooltip(&self.perf_btn, &perf_tip);
    }
}

pub(super) fn render_recording_pill(
    record_pill_btn: &gtk4::Button,
    active: bool,
    elapsed_ms: u64,
    horizontal: bool,
    rail_w: i32,
    loc: UiLocale,
) {
    if !active {
        record_pill_btn.set_visible(false);
        record_pill_btn.remove_css_class("pulsing");
        return;
    }
    let secs = elapsed_ms / 1000;
    let mm = secs / 60;
    let ss = secs % 60;
    let dims = RailCellDims::for_rail(rail_w);
    if horizontal {
        let label = match loc {
            UiLocale::ZhCn => format!("● 录制 {mm:02}:{ss:02}"),
            UiLocale::EnUs => format!("● REC {mm:02}:{ss:02}"),
        };
        record_pill_btn.set_label(&label);
        record_pill_btn.set_size_request(-1, dims.pod_btn_dim);
    } else {
        // Reuse the existing `gtk4::Image` child across 1s elapsed ticks to avoid widget churn.
        let rec_icon = record_pill_btn
            .child()
            .and_then(|c| c.downcast::<gtk4::Image>().ok())
            .unwrap_or_else(|| {
                let img = gtk4::Image::from_icon_name(resolve_first_available_icon(&[
                    "media-record-symbolic",
                    "radio-checked-symbolic",
                    "media-playback-stop-symbolic",
                ]));
                record_pill_btn.set_child(Some(&img));
                img
            });
        rec_icon.set_pixel_size(if rail_w <= 46 { 12 } else { 16 });
        record_pill_btn.set_size_request(dims.compact_record_dim, dims.compact_record_dim.min(28));
    }
    let tip = match loc {
        UiLocale::ZhCn => format!("正在录制 {mm:02}:{ss:02} · 点击停止并保存"),
        UiLocale::EnUs => format!("Recording {mm:02}:{ss:02} · Click to stop & save"),
    };
    set_accessible_tooltip(record_pill_btn, &tip);
    // Keep `.pulsing` continuously active while recording so CSS `@keyframes nd-record-pulse`
    // animates smoothly without fighting a 1s class-toggle reset.
    if !record_pill_btn.has_css_class("pulsing") {
        record_pill_btn.add_css_class("pulsing");
    }
    record_pill_btn.set_visible(true);
}

/// Strictly single-language tooltip copy for the ambient `Spatial Rail` Focus Timer pill.
pub(super) fn format_focus_timer_rail_tooltip(badge: &FocusTimerRailBadge, loc: UiLocale) -> String {
    match (badge.is_break, loc) {
        (false, UiLocale::ZhCn) => {
            format!("专注计时 · 剩余 {} · 点击打开快捷控制舱", badge.remaining_mmss)
        }
        (true, UiLocale::ZhCn) => {
            format!("休息计时 · 剩余 {} · 点击打开快捷控制舱", badge.remaining_mmss)
        }
        (false, UiLocale::EnUs) => {
            format!("Focus timer · {} left · Click for Quick Deck", badge.remaining_mmss)
        }
        (true, UiLocale::EnUs) => {
            format!("Break timer · {} left · Click for Quick Deck", badge.remaining_mmss)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_focus_timer_badge_widgets(
    badge: Option<&FocusTimerRailBadge>,
    horizontal: bool,
    rail_w: i32,
    loc: UiLocale,
    btn: &gtk4::Button,
    inner: &gtk4::Box,
    icon: &gtk4::Image,
    label: &gtk4::Label,
    last_focus_visible: &Cell<bool>,
    capsule: &gtk4::Box,
    last_mpris_visible: &Cell<bool>,
    last_perf_visible: &Cell<bool>,
    last_dnd_visible: &Cell<bool>,
    last_mic_muted_visible: &Cell<bool>,
    last_awake_visible: &Cell<bool>,
) {
    let active_badge = badge.filter(|b| b.running);
    let Some(b) = active_badge else {
        btn.set_visible(false);
        btn.remove_css_class("active");
        btn.remove_css_class("warn");
        btn.set_tooltip_text(None);
        last_focus_visible.set(false);
        let any = last_mpris_visible.get()
            || last_perf_visible.get()
            || last_dnd_visible.get()
            || last_mic_muted_visible.get()
            || last_awake_visible.get();
        capsule.set_visible(any);
        return;
    };

    let icon_name = if b.is_break {
        resolve_first_available_icon(&[
            "preferences-desktop-display-symbolic",
            "weather-clear-symbolic",
        ])
    } else {
        resolve_first_available_icon(&["alarm-symbolic", "preferences-system-time-symbolic"])
    };
    icon.set_icon_name(Some(icon_name));
    label.set_text(&b.remaining_mmss);
    inner.set_orientation(if horizontal {
        gtk4::Orientation::Horizontal
    } else {
        gtk4::Orientation::Vertical
    });
    inner.set_spacing(if horizontal { 4 } else { 1 });
    let dims = RailCellDims::for_rail(rail_w);
    btn.set_size_request(
        if horizontal { -1 } else { dims.pod_btn_dim },
        if horizontal { dims.pod_btn_dim } else { -1 },
    );

    if b.is_break {
        btn.remove_css_class("active");
        btn.add_css_class("warn");
    } else {
        btn.remove_css_class("warn");
        btn.add_css_class("active");
    }
    set_accessible_tooltip(btn, &format_focus_timer_rail_tooltip(b, loc));
    btn.set_visible(true);
    last_focus_visible.set(true);
    capsule.set_visible(true);
}

fn format_wireless_device_tooltip_line(dev: &WirelessBatteryDevice, loc: UiLocale) -> String {
    match dev.percent {
        Some(pct) => match dev.charging_state {
            WirelessChargingState::Charging => match loc {
                UiLocale::ZhCn => format!("{} · {pct}%（充电中）", dev.name),
                UiLocale::EnUs => format!("{} · {pct}% (Charging)", dev.name),
            },
            WirelessChargingState::Full => match loc {
                UiLocale::ZhCn => format!("{} · {pct}%（已充满）", dev.name),
                UiLocale::EnUs => format!("{} · {pct}% (Full)", dev.name),
            },
            WirelessChargingState::Discharging
            | WirelessChargingState::NotCharging
            | WirelessChargingState::Unknown => format!("{} · {pct}%", dev.name),
        },
        None if dev.needs_udev_permission => match loc {
            UiLocale::ZhCn => {
                format!("{} · 需要外设读取权限（右键前往一键授权）", dev.name)
            }
            UiLocale::EnUs => format!(
                "{} · Needs peripheral permission (Right-click to fix)",
                dev.name
            ),
        },
        None => match loc {
            UiLocale::ZhCn => format!("{} · 电量暂不可用", dev.name),
            UiLocale::EnUs => format!("{} · Battery unavailable", dev.name),
        },
    }
}

pub(super) fn summarize_rail_wireless_battery(
    devices: &[WirelessBatteryDevice],
    loc: UiLocale,
) -> Option<RailWirelessBatterySummary> {
    if devices.is_empty() {
        return None;
    }

    let tooltip = devices
        .iter()
        .map(|dev| format_wireless_device_tooltip_line(dev, loc))
        .collect::<Vec<_>>()
        .join("\n");

    if let Some((dev, pct)) = devices
        .iter()
        .filter_map(|d| d.percent.map(|p| (d, p)))
        .min_by_key(|(_, p)| *p)
    {
        let severity = if pct <= 10 {
            WirelessPillSeverity::Critical
        } else if pct <= 20 {
            WirelessPillSeverity::Warning
        } else {
            WirelessPillSeverity::Normal
        };
        return Some(RailWirelessBatterySummary {
            icon_name: dev.kind.icon_name(),
            label_text: format!("{pct}%"),
            severity,
            tooltip,
        });
    }

    let perm_dev = devices.iter().find(|d| d.needs_udev_permission);
    let target = perm_dev.unwrap_or(&devices[0]);
    Some(RailWirelessBatterySummary {
        icon_name: target.kind.icon_name(),
        label_text: if perm_dev.is_some() {
            "!".to_string()
        } else {
            "--".to_string()
        },
        severity: if perm_dev.is_some() {
            WirelessPillSeverity::PermissionNeeded
        } else {
            WirelessPillSeverity::Normal
        },
        tooltip,
    })
}
