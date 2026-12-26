//! Pure view-model projection and GTK4 widget application for `MicroOsdSurface` payloads.
//!
//! - **Owns**: Translating [`OsdPayload`] and Desktop Mode keys into [`OsdViewModel`] values
//!   with exact single-language copy and semantic tone parity against `../stage_projection.rs`,
//!   plus mutating GTK widgets and volume tone CSS classes.
//! - **Does NOT own**: Window construction (`build.rs`) or hide timer lifecycle (`lifecycle.rs`).
//! - **Safety boundaries**: Guards non-finite custom progress values and strips canonical 17-char
//!   Unicode Bidi/control chars identically to `StageOsdState::sanitized()` (hiding the bar on
//!   `NaN`/±`inf`), marks dynamic wallpaper filenames with `.nd-user-content` without leaking full
//!   paths, and emits strictly single-language labels via `niridesk_design::tr`.

use std::path::Path;

use gtk4::prelude::*;
use niridesk_design::{Rgb, tr};
use niridesk_ipc::{OsdPayload, UiLocale};

use super::MicroOsdSurface;
use crate::surfaces::osd::stage_projection::{
    VolumeOsdTone, classify_volume_osd_tone, format_desktop_mode_osd,
};
use crate::surfaces::{notification_bell_icon_name, perf_mode_icon_name, wallpaper_icon_name};

/// Leading visual glyph rendered inside the OSD pill (symbolic icon or color swatch circle).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum OsdVisual {
    StaticIcon(&'static str),
    DynamicIcon(String),
    Swatch([u8; 3]),
}

/// Pure, GTK-independent presentation model verified for parity with `StageOsdState`.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct OsdViewModel {
    pub visual: OsdVisual,
    pub title: String,
    pub is_user_content: bool,
    pub progress: Option<f64>,
    pub value_label: String,
    pub value_width_chars: i32,
    pub tone: VolumeOsdTone,
}

/// Project a Desktop Mode confirmation key into a GTK4 OSD view model sharing exact copy
/// with `project_desktop_mode_to_stage_osd`.
pub(super) fn resolve_desktop_mode_view_model(mode_key: &str, locale: UiLocale) -> OsdViewModel {
    let (icon_name, title, status_label) = format_desktop_mode_osd(mode_key, locale);
    OsdViewModel {
        visual: OsdVisual::StaticIcon(icon_name),
        title: title.to_string(),
        is_user_content: false,
        progress: None,
        value_label: status_label.to_string(),
        value_width_chars: -1,
        tone: VolumeOsdTone::Normal,
    }
}

/// Canonical 17 invisible Unicode Bidi/format controls (`U+061C`, `U+200B..=U+200F`,
/// `U+202A..=U+202E`, `U+2060`, `U+2066..=U+2069`, `U+FEFF`).
#[inline]
const fn is_bidi_format_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Sanitize an untrusted OSD title identically to `StageOsdState::sanitized()`:
/// whitespace-first collapse, canonical 17-char Bidi/control strip, and 48-scalar hard cap.
pub(super) fn sanitize_osd_title(raw: &str) -> String {
    const MAX_OSD_TITLE_CHARS: usize = 48;
    let mut out = String::with_capacity(raw.len().min(MAX_OSD_TITLE_CHARS * 4));
    let mut prev_space = true;
    let mut count = 0_usize;

    for ch in raw.chars() {
        if matches!(ch, '\r' | '\n' | '\t' | '\u{0085}')
            || (!ch.is_control() && ch.is_whitespace())
        {
            if !prev_space && count < MAX_OSD_TITLE_CHARS {
                out.push(' ');
                count += 1;
                prev_space = true;
            }
            continue;
        }
        if is_bidi_format_char(ch) || ch.is_control() {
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

/// Project an [`OsdPayload`] into a GTK4 OSD view model matching `project_osd_payload_to_stage`.
pub(super) fn resolve_payload_view_model(payload: &OsdPayload, loc: UiLocale) -> OsdViewModel {
    match payload {
        OsdPayload::Volume {
            percent,
            muted,
            device_label,
        } => {
            let tone = classify_volume_osd_tone(*percent, *muted);
            let icon = if *muted || *percent == 0 {
                "audio-volume-muted-symbolic"
            } else if *percent < 35 {
                "audio-volume-low-symbolic"
            } else if *percent < 75 {
                "audio-volume-medium-symbolic"
            } else {
                "audio-volume-high-symbolic"
            };
            let max_v = if *percent > 100 { 150.0 } else { 100.0 };
            let progress = if *muted {
                0.0
            } else {
                (f64::from(*percent) / max_v).clamp(0.0, 1.0)
            };
            OsdViewModel {
                visual: OsdVisual::StaticIcon(icon),
                title: sanitize_osd_title(
                    device_label
                        .as_deref()
                        .unwrap_or(tr(loc, "音频输出", "Audio Output")),
                ),
                is_user_content: false,
                progress: Some(progress),
                value_label: if *muted {
                    tr(loc, "静音", "Muted").to_string()
                } else {
                    format!("{percent}%")
                },
                value_width_chars: if *muted { -1 } else { 5 },
                tone,
            }
        }
        OsdPayload::MicMute { muted } => OsdViewModel {
            visual: OsdVisual::StaticIcon(if *muted {
                "microphone-sensitivity-muted-symbolic"
            } else {
                "microphone-sensitivity-high-symbolic"
            }),
            title: tr(loc, "麦克风输入", "Microphone").to_string(),
            is_user_content: false,
            progress: None,
            value_label: if *muted {
                tr(loc, "已静音", "Muted")
            } else {
                tr(loc, "已开启", "Live")
            }
            .to_string(),
            value_width_chars: -1,
            tone: VolumeOsdTone::Normal,
        },
        OsdPayload::Brightness {
            percent,
            output_name,
        } => OsdViewModel {
            visual: OsdVisual::StaticIcon("display-brightness-symbolic"),
            title: sanitize_osd_title(
                output_name
                    .as_deref()
                    .unwrap_or(tr(loc, "屏幕亮度", "Brightness")),
            ),
            is_user_content: false,
            progress: Some((f64::from(*percent) / 100.0).clamp(0.0, 1.0)),
            value_label: format!("{percent}%"),
            value_width_chars: 5,
            tone: VolumeOsdTone::Normal,
        },
        OsdPayload::PerformanceMode { mode, auto_enabled } => OsdViewModel {
            visual: OsdVisual::StaticIcon(perf_mode_icon_name(*mode)),
            title: if *auto_enabled {
                tr(loc, "性能调度（自动）", "Performance (Auto)")
            } else {
                tr(loc, "性能调度", "Performance")
            }
            .to_string(),
            is_user_content: false,
            progress: None,
            value_label: mode.label(loc).to_string(),
            value_width_chars: -1,
            tone: VolumeOsdTone::Normal,
        },
        OsdPayload::IdleInhibit { active } => OsdViewModel {
            visual: OsdVisual::StaticIcon("weather-clear-symbolic"),
            title: tr(loc, "常亮防休眠", "Stay Awake").to_string(),
            is_user_content: false,
            progress: None,
            value_label: if *active {
                tr(loc, "已启用", "Enabled")
            } else {
                tr(loc, "已关闭", "Disabled")
            }
            .to_string(),
            value_width_chars: -1,
            tone: VolumeOsdTone::Normal,
        },
        OsdPayload::DoNotDisturb { enabled } => OsdViewModel {
            visual: OsdVisual::StaticIcon(notification_bell_icon_name(*enabled)),
            title: tr(loc, "勿扰模式", "Do Not Disturb").to_string(),
            is_user_content: false,
            progress: None,
            value_label: if *enabled {
                tr(loc, "已开启", "Enabled")
            } else {
                tr(loc, "已关闭", "Disabled")
            }
            .to_string(),
            value_width_chars: -1,
            tone: VolumeOsdTone::Normal,
        },
        OsdPayload::WallpaperChanged { path } => {
            let disp_opt = Path::new(path)
                .file_name()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty());
            // Mark dynamic wallpaper filename as user content so `zh_CN` static copy checks
            // stay strict while never exposing the full home directory path.
            let (title, is_user_content) = match disp_opt {
                Some(fname) => (sanitize_osd_title(fname), true),
                None => (tr(loc, "桌面壁纸", "Wallpaper").to_string(), false),
            };
            OsdViewModel {
                visual: OsdVisual::StaticIcon(wallpaper_icon_name()),
                title,
                is_user_content,
                progress: None,
                value_label: tr(loc, "壁纸已切换", "Wallpaper").to_string(),
                value_width_chars: -1,
                tone: VolumeOsdTone::Normal,
            }
        }
        OsdPayload::MediaPlayback {
            title,
            artist,
            playing,
        } => {
            let display_title = match (title.trim(), artist.trim()) {
                ("", a) => a.to_string(),
                (t, "") => t.to_string(),
                (t, a) => format!("{t} · {a}"),
            };
            OsdViewModel {
                visual: OsdVisual::StaticIcon(if *playing {
                    "media-playback-start-symbolic"
                } else {
                    "media-playback-pause-symbolic"
                }),
                title: sanitize_osd_title(&display_title),
                is_user_content: false,
                progress: None,
                value_label: if *playing {
                    tr(loc, "播放", "Playing")
                } else {
                    tr(loc, "暂停", "Paused")
                }
                .to_string(),
                value_width_chars: -1,
                tone: VolumeOsdTone::Normal,
            }
        }
        OsdPayload::Custom {
            icon,
            label,
            progress,
        } => {
            let visual = if let Some(hex) = icon.strip_prefix("color-swatch:")
                && let Ok(rgb) = Rgb::from_hex(hex)
            {
                OsdVisual::Swatch([rgb.r, rgb.g, rgb.b])
            } else if icon.is_empty() {
                OsdVisual::StaticIcon("dialog-information-symbolic")
            } else {
                OsdVisual::DynamicIcon(icon.clone())
            };
            // Match `StageOsdState::sanitized()` by dropping NaN/infinite progress values so
            // GTK fallback never renders an invalid fill bar or "NaN%" label.
            let (norm_progress, value_label, value_width_chars) = match progress {
                Some(p) if p.is_finite() => {
                    let c = f64::from(p.clamp(0.0, 1.0));
                    (Some(c), format!("{:.0}%", c * 100.0), 5)
                }
                _ => (None, String::new(), -1),
            };
            OsdViewModel {
                visual,
                title: sanitize_osd_title(label),
                is_user_content: false,
                progress: norm_progress,
                value_label,
                value_width_chars,
                tone: VolumeOsdTone::Normal,
            }
        }
    }
}

/// Apply an [`OsdViewModel`] onto `MicroOsdSurface`'s GTK4 widgets without arming timers.
pub(super) fn apply_view_model(surface: &MicroOsdSurface, vm: &OsdViewModel) {
    surface.swatch_dot.set_visible(false);
    surface.icon_image.set_visible(true);
    if vm.is_user_content {
        surface.title_label.add_css_class("nd-user-content");
    } else {
        surface.title_label.remove_css_class("nd-user-content");
    }
    apply_volume_tone(surface, vm.tone);

    match &vm.visual {
        OsdVisual::StaticIcon(name) => surface.icon_image.set_icon_name(Some(name)),
        OsdVisual::DynamicIcon(name) => surface.icon_image.set_icon_name(Some(name.as_str())),
        OsdVisual::Swatch([r, g, b]) => {
            surface.swatch_rgb.set((
                f64::from(*r) / 255.0,
                f64::from(*g) / 255.0,
                f64::from(*b) / 255.0,
            ));
            surface.icon_image.set_visible(false);
            surface.swatch_dot.set_visible(true);
            surface.swatch_dot.queue_draw();
        }
    }

    surface.title_label.set_text(&vm.title);
    if let Some(p) = vm.progress {
        surface.level_bar.set_visible(true);
        surface.level_bar.set_value(p);
    } else {
        surface.level_bar.set_visible(false);
    }
    surface.value_label.set_width_chars(vm.value_width_chars);
    surface.value_label.set_text(&vm.value_label);
}

fn apply_volume_tone(surface: &MicroOsdSurface, tone: VolumeOsdTone) {
    for w in [
        surface.pill.upcast_ref::<gtk4::Widget>(),
        surface.level_bar.upcast_ref::<gtk4::Widget>(),
        surface.value_label.upcast_ref::<gtk4::Widget>(),
    ] {
        w.remove_css_class("overamp");
        w.remove_css_class("warn");
        w.remove_css_class("nd-badge-warn");
        w.remove_css_class("muted");
        w.remove_css_class("dim");
    }
    match tone {
        VolumeOsdTone::Normal => {}
        VolumeOsdTone::Overamp => {
            surface.pill.add_css_class("overamp");
            surface.level_bar.add_css_class("overamp");
            surface.value_label.add_css_class("warn");
            surface.value_label.add_css_class("nd-badge-warn");
        }
        VolumeOsdTone::Muted => {
            surface.pill.add_css_class("muted");
            surface.level_bar.add_css_class("muted");
            surface.value_label.add_css_class("dim");
        }
    }
}
