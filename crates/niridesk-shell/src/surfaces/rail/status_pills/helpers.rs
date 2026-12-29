//! Pure helpers, scroll-step resolvers, recording pill renderer, focus-timer tooltip/widget
//! updater, and wireless peripheral battery summarizer for `Spatial Rail` status pods.
//!
//! - **Owns**: `WirelessPillSeverity`, `RailWirelessBatterySummary`, `BundledIconTintKey`,
//!   `resolve_volume_scroll_step`, `resolve_brightness_scroll_step`,
//!   `compute_activity_capsule_sig`, `render_recording_pill`, `format_focus_timer_rail_tooltip`,
//!   `apply_focus_timer_badge_widgets`, `format_wireless_device_tooltip_line`, and
//!   `summarize_rail_wireless_battery`.
//! - **Does NOT own**: Section widget construction (`center_zone`, `controls_build`) or model
//!   sync methods (`controls_sync`).

use std::cell::Cell;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{PerfMode, UiLocale};
use niridesk_sys::{WirelessBatteryDevice, WirelessChargingState};

use super::super::layout_reflow::RailCellDims;
use super::super::set_accessible_tooltip;
use crate::surfaces::mpris_shared::sanitize_mpris_text;
use crate::surfaces::quick_deck::focus_timer::FocusTimerRailBadge;
use crate::surfaces::resolve_first_available_icon;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::surfaces::rail) enum WirelessPillSeverity {
    Normal,
    Warning,
    Critical,
    PermissionNeeded,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::surfaces::rail) struct RailWirelessBatterySummary {
    pub icon_name: &'static str,
    pub label_text: String,
    pub severity: WirelessPillSeverity,
    pub tooltip: String,
}

/// Cache key preventing redundant SVG rasterization of bundled AI/Deck symbolic icons
/// when theme ink/accent colors and active panel states have not changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct BundledIconTintKey {
    pub ink: (u8, u8, u8),
    pub accent: (u8, u8, u8),
    pub ai_open: bool,
    pub deck_open: bool,
}

/// Resolve a clamped discrete volume scroll step (`±5%` per wheel notch) within
/// `[0..=100]` (normal) or `[0..=150]` (over-amplification enabled).
/// Returns `Some((next_percent, effective_delta))` when the bounded delta is non-zero.
pub(in crate::surfaces::rail) fn resolve_volume_scroll_step(
    dy: f64,
    current_percent: u16,
    overamp_enabled: bool,
) -> Option<(u16, i16)> {
    if !dy.is_finite() || dy.abs() < 0.05 {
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
pub(in crate::surfaces::rail) fn resolve_brightness_scroll_step(
    dy: f64,
    current_percent: u8,
    available: bool,
) -> Option<(u8, i16)> {
    if !available || !dy.is_finite() || dy.abs() < 0.05 {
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
// All 9 visible capsule inputs hashed flat to avoid an intermediate snapshot struct.
#[allow(clippy::too_many_arguments)]
pub(in crate::surfaces::rail) fn compute_activity_capsule_sig(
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

pub(in crate::surfaces::rail) fn render_recording_pill(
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
pub(in crate::surfaces::rail) fn format_focus_timer_rail_tooltip(
    badge: &FocusTimerRailBadge,
    loc: UiLocale,
) -> String {
    match (badge.is_break, loc) {
        (false, UiLocale::ZhCn) => {
            format!(
                "专注计时 · 剩余 {} · 点击打开快捷控制舱",
                badge.remaining_mmss
            )
        }
        (true, UiLocale::ZhCn) => {
            format!(
                "休息计时 · 剩余 {} · 点击打开快捷控制舱",
                badge.remaining_mmss
            )
        }
        (false, UiLocale::EnUs) => {
            format!(
                "Focus timer · {} left · Click for Quick Deck",
                badge.remaining_mmss
            )
        }
        (true, UiLocale::EnUs) => {
            format!(
                "Break timer · {} left · Click for Quick Deck",
                badge.remaining_mmss
            )
        }
    }
}

// Flat focus-timer widget refs and presentation inputs (15 args) avoid a single-use struct.
#[allow(clippy::too_many_arguments)]
pub(super) fn apply_focus_timer_badge_widgets(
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
    let clean_name = sanitize_mpris_text(&dev.name, 64);
    let name = if clean_name.is_empty() {
        tr(loc, "无线外设", "Wireless Device")
    } else {
        &clean_name
    };
    if dev.percent.is_none()
        && let Some(level) = dev.level
    {
        let (zh, en) = level.labels();
        return format!("{name} · {}", tr(loc, zh, en));
    }
    match dev.percent {
        Some(pct) => match dev.charging_state {
            WirelessChargingState::Charging => match loc {
                UiLocale::ZhCn => format!("{name} · {pct}%（充电中）"),
                UiLocale::EnUs => format!("{name} · {pct}% (Charging)"),
            },
            WirelessChargingState::Full => match loc {
                UiLocale::ZhCn => format!("{name} · {pct}%（已充满）"),
                UiLocale::EnUs => format!("{name} · {pct}% (Full)"),
            },
            WirelessChargingState::Discharging
            | WirelessChargingState::NotCharging
            | WirelessChargingState::Unknown => format!("{name} · {pct}%"),
        },

        None if dev.needs_udev_permission => match loc {
            UiLocale::ZhCn => {
                format!("{name} · 当前会话无法读取（右键查看详情）")
            }
            UiLocale::EnUs => format!("{name} · Access unavailable (Right-click for details)"),
        },
        None => match loc {
            UiLocale::ZhCn => format!("{name} · 电量暂不可用"),
            UiLocale::EnUs => format!("{name} · Battery unavailable"),
        },
    }
}

pub(in crate::surfaces::rail) fn summarize_rail_wireless_battery(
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

    if let Some((dev, level)) = devices
        .iter()
        .filter_map(|d| d.level.map(|level| (d, level)))
        .min_by_key(|(_, level)| *level)
    {
        use niridesk_sys::WirelessBatteryLevel::*;
        let (zh, en) = level.labels();
        return Some(RailWirelessBatterySummary {
            icon_name: dev.kind.icon_name(),
            label_text: tr(loc, zh, en).to_owned(),
            severity: match level {
                Critical => WirelessPillSeverity::Critical,
                Low => WirelessPillSeverity::Warning,
                _ => WirelessPillSeverity::Normal,
            },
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
