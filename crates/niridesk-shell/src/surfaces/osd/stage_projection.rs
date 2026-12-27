//! Pure single-language copy formatters, semantic tone classifiers, and `StageOsdState`
//! projections shared between GTK4 `MicroOsdSurface` and `niridesk-stage-osd`.

use std::path::Path;

use niridesk_design::{Rgb, tr};
use niridesk_ipc::stage::{StageOsdState, StageOsdTone};
use niridesk_ipc::{OsdPayload, UiLocale};
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;

use super::reclaim::compute_osd_bottom_margin;
use crate::surfaces::resolve_first_available_icon;

/// Sanitize an untrusted OSD title identically across GTK4 and Stage:
/// whitespace-first collapse (so `\r`, `\n`, `\t`, `\x0B`, `\x0C`, and `\u{0085}` become `' '`),
/// canonical 17-char Bidi/control strip, and 48-scalar hard cap.
pub(crate) fn sanitize_osd_title(raw: &str) -> String {
    const MAX_OSD_TITLE_CHARS: usize = 48;
    let mut out = String::with_capacity(raw.len().min(MAX_OSD_TITLE_CHARS * 4));
    let mut prev_space = true;
    let mut count = 0_usize;

    for ch in raw.chars() {
        // Check `is_whitespace()` BEFORE `is_control()` so VT (`\x0B`), FF (`\x0C`),
        // CR, LF, TAB, and NEL act as word separators instead of gluing adjacent tokens.
        if ch.is_whitespace() {
            if !prev_space && count < MAX_OSD_TITLE_CHARS {
                out.push(' ');
                count += 1;
                prev_space = true;
            }
            continue;
        }
        if is_bidi_or_invisible_format(ch) || ch.is_control() {
            continue;
        }
        if count >= MAX_OSD_TITLE_CHARS {
            break;
        }
        out.push(ch);
        count += 1;
        prev_space = false;
    }

    while out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Sanitize an optional OSD title, treating empty/whitespace/Bidi-only values as absent.
pub(crate) fn sanitize_optional_osd_title(raw: Option<&str>) -> Option<String> {
    raw.map(sanitize_osd_title).filter(|s| !s.is_empty())
}

/// Resolve `(symbolic_icon_name, title, status_label)` for Desktop Mode switch OSD feedback.
/// Guaranteed strictly single-language for both `UiLocale::ZhCn` and `UiLocale::EnUs`.
pub(crate) fn format_desktop_mode_osd(
    mode_key: &str,
    locale: UiLocale,
) -> (&'static str, &'static str, &'static str) {
    let norm = mode_key.trim().to_ascii_lowercase();
    let title = tr(locale, "桌面模式", "Desktop Mode");
    match norm.as_str() {
        "focus" | "work" | "study" => (
            resolve_first_available_icon(&[
                "weather-clear-night-symbolic",
                "notifications-disabled-symbolic",
            ]),
            title,
            tr(locale, "专注模式", "Focus"),
        ),
        "gaming" | "game" => (
            resolve_first_available_icon(&["input-gaming-symbolic", "applications-games-symbolic"]),
            title,
            tr(locale, "游戏模式", "Gaming"),
        ),
        "presentation" | "present" | "meeting" => (
            resolve_first_available_icon(&[
                "video-display-symbolic",
                "preferences-desktop-display-symbolic",
            ]),
            title,
            tr(locale, "演示模式", "Presentation"),
        ),
        "eco" | "saver" | "battery" => (
            resolve_first_available_icon(&[
                "power-profile-power-saver-symbolic",
                "battery-good-symbolic",
            ]),
            title,
            tr(locale, "节能模式", "Eco"),
        ),
        "undo" | "restore" => (
            resolve_first_available_icon(&["edit-undo-symbolic", "view-refresh-symbolic"]),
            title,
            tr(locale, "已恢复先前模式", "Restored"),
        ),
        _ => (
            resolve_first_available_icon(&[
                "preferences-desktop-display-symbolic",
                "dialog-information-symbolic",
            ]),
            title,
            tr(locale, "已切换", "Updated"),
        ),
    }
}

/// Project a Desktop Mode switch into a sanitized [`StageOsdState`] sharing identical copy
/// with GTK4's `MicroOsdSurface`.
pub(crate) fn project_desktop_mode_to_stage_osd(
    mode_key: &str,
    locale: UiLocale,
    monitor_height_px: i32,
    timeout_ms: u32,
) -> StageOsdState {
    let (icon_name, title, status_label) = format_desktop_mode_osd(mode_key, locale);
    StageOsdState {
        title: title.to_string(),
        value_label: Some(status_label.to_string()),
        progress: None,
        icon_slot: Some(icon_name.chars().take(24).collect()),
        swatch_rgb: None,
        tone: StageOsdTone::Normal,
        bottom_margin_px: compute_osd_bottom_margin(monitor_height_px),
        timeout_ms,
    }
    .sanitized()
}

/// Project an [`OsdPayload`] into a sanitized [`StageOsdState`] sharing identical single-language
/// copy and semantic tone rules with GTK4's `MicroOsdSurface`.
pub(crate) fn project_osd_payload_to_stage(
    payload: &OsdPayload,
    locale: UiLocale,
    monitor_height_px: i32,
    timeout_ms: u32,
) -> StageOsdState {
    let margin = compute_osd_bottom_margin(monitor_height_px);
    let mut state = StageOsdState {
        bottom_margin_px: margin,
        timeout_ms,
        ..StageOsdState::default()
    };
    match payload {
        OsdPayload::Volume {
            percent,
            muted,
            device_label,
        } => {
            state.tone = match classify_volume_osd_tone(*percent, *muted) {
                VolumeOsdTone::Normal => StageOsdTone::Normal,
                VolumeOsdTone::Overamp => StageOsdTone::Warn,
                VolumeOsdTone::Muted => StageOsdTone::Muted,
            };
            state.icon_slot = Some("vol".to_string());
            state.title = sanitize_optional_osd_title(device_label.as_deref())
                .unwrap_or_else(|| tr(locale, "音频输出", "Audio Output").to_string());
            let max_v = if *percent > 100 { 150.0 } else { 100.0 };
            state.progress = Some(if *muted {
                0.0
            } else {
                (f32::from(*percent) / max_v).clamp(0.0, 1.0)
            });
            state.value_label = Some(if *muted {
                tr(locale, "静音", "Muted").to_string()
            } else {
                format!("{percent}%")
            });
        }
        OsdPayload::MicMute { muted } => {
            state.tone = if *muted {
                StageOsdTone::Muted
            } else {
                StageOsdTone::Normal
            };
            state.icon_slot = Some("mic_muted".to_string());
            state.title = tr(locale, "麦克风输入", "Microphone").to_string();
            state.value_label = Some(if *muted {
                tr(locale, "已静音", "Muted").to_string()
            } else {
                tr(locale, "已开启", "Live").to_string()
            });
        }
        OsdPayload::Brightness {
            percent,
            output_name,
        } => {
            state.icon_slot = Some("brightness".to_string());
            state.title = sanitize_optional_osd_title(output_name.as_deref())
                .unwrap_or_else(|| tr(locale, "屏幕亮度", "Brightness").to_string());
            state.progress = Some((f32::from(*percent) / 100.0).clamp(0.0, 1.0));
            state.value_label = Some(format!("{percent}%"));
        }
        OsdPayload::PerformanceMode { mode, auto_enabled } => {
            state.icon_slot = Some("perf".to_string());
            state.title = if *auto_enabled {
                tr(locale, "性能调度（自动）", "Performance (Auto)")
            } else {
                tr(locale, "性能调度", "Performance")
            }
            .to_string();
            state.value_label = Some(mode.label(locale).to_string());
        }
        OsdPayload::IdleInhibit { active } => {
            state.icon_slot = Some("awake".to_string());
            state.title = tr(locale, "常亮防休眠", "Stay Awake").to_string();
            state.value_label = Some(if *active {
                tr(locale, "已启用", "Enabled").to_string()
            } else {
                tr(locale, "已关闭", "Disabled").to_string()
            });
        }
        OsdPayload::DoNotDisturb { enabled } => {
            state.icon_slot = Some("notif".to_string());
            state.title = tr(locale, "勿扰模式", "Do Not Disturb").to_string();
            state.value_label = Some(if *enabled {
                tr(locale, "已开启", "Enabled").to_string()
            } else {
                tr(locale, "已关闭", "Disabled").to_string()
            });
        }
        OsdPayload::WallpaperChanged { path } => {
            state.icon_slot = Some("wallpaper".to_string());
            state.title = Path::new(path)
                .file_name()
                .and_then(|s| s.to_str())
                .map(sanitize_osd_title)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| tr(locale, "桌面壁纸", "Wallpaper").to_string());
            state.value_label = Some(tr(locale, "壁纸已切换", "Wallpaper").to_string());
        }
        OsdPayload::MediaPlayback {
            title,
            artist,
            playing,
        } => {
            state.icon_slot = Some("media".to_string());
            state.title = sanitize_osd_title(&match (title.trim(), artist.trim()) {
                ("", a) => a.to_string(),
                (t, "") => t.to_string(),
                (t, a) => format!("{t} · {a}"),
            });
            state.value_label = Some(if *playing {
                tr(locale, "播放", "Playing").to_string()
            } else {
                tr(locale, "暂停", "Paused").to_string()
            });
        }
        OsdPayload::Custom {
            icon,
            label,
            progress,
        } => {
            if let Some(hex) = icon.strip_prefix("color-swatch:")
                && let Ok(rgb) = Rgb::from_hex(hex)
            {
                state.swatch_rgb = Some([rgb.r, rgb.g, rgb.b]);
            }
            state.title = sanitize_osd_title(label);
            if let Some(p) = progress
                && p.is_finite()
            {
                let clamped = p.clamp(0.0, 1.0);
                // Normalize IEEE-754 `-0.0` so `format!("{:.0}%")` never emits `"-0%"`.
                let c = if clamped == 0.0 { 0.0 } else { clamped };
                state.progress = Some(c);
                state.value_label = Some(format!("{:.0}%", c * 100.0));
            }
        }
    }
    state.sanitized()
}

pub(crate) fn swatch_ring_uses_light_border(r: f64, g: f64, b: f64) -> bool {
    let to_u8 = |v: f64| {
        if !v.is_finite() {
            0
        } else {
            (v.clamp(0.0, 1.0) * 255.0).round() as u8
        }
    };
    let c = Rgb::new(to_u8(r), to_u8(g), to_u8(b));
    c.contrast_ratio(Rgb::WHITE) >= c.contrast_ratio(Rgb::BLACK)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VolumeOsdTone {
    Normal,
    Overamp,
    Muted,
}

pub(crate) const fn classify_volume_osd_tone(percent: u16, muted: bool) -> VolumeOsdTone {
    if muted {
        VolumeOsdTone::Muted
    } else if percent > 100 {
        VolumeOsdTone::Overamp
    } else {
        VolumeOsdTone::Normal
    }
}

pub(super) const fn loc_or_def(loc: UiLocale) -> UiLocale {
    loc
}
