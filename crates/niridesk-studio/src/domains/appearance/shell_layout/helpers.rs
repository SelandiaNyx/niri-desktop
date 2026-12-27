//! Pure, display-free helpers for `shell_layout`.
//!
//! - **What this file owns**: Opacity/frosted threshold evaluation, preset-aware opacity override
//!   resolution, `conf/desktop-settings.kdl` path derivation, and single-language `zh_CN`/`en_US`
//!   status/badge/tooltip formatters.
//! - **Does NOT own**: GTK4 widget creation, `DomainCoordinator` dispatch, or filesystem I/O.
//! - **Safety boundaries**: Pure deterministic functions with zero side effects and zero panicking
//!   unwraps; safe to exercise directly under headless unit tests.

use std::fmt;
use std::path::{Path, PathBuf};

use niridesk_design::tr;
use niridesk_ipc::{RailStyle, UiLocale};

use crate::domains::sanitize::sanitize_single_line;
use crate::runtime::ActiveThemeConfig;

/// Maximum normalized diagnostic error characters emitted by `niri_anim_error_message`.
const MAX_ERROR_DISPLAY_CHARS: usize = 240;

/// Opacity cutoff below which surfaces count as translucent frosted glass.
const FROSTED_OPACITY_THRESHOLD: f32 = 0.99;

/// Fallback translucent studio opacity when enabling frosted mode on an opaque preset.
const OPAQUE_PRESET_FROST_OVERRIDE: f32 = 0.92;

/// Return a finite effective studio opacity in `[0.0, 1.0]`, falling back from non-finite
/// overrides to `studio_opacity`, and finally to `1.0` if both stored values are non-finite.
fn effective_studio_opacity(cfg: &ActiveThemeConfig) -> f32 {
    cfg.opacity_override
        .filter(|v| v.is_finite())
        .or_else(|| {
            let base = cfg.resolved.elevation.studio_opacity;
            base.is_finite().then_some(base)
        })
        .unwrap_or(1.0)
        .clamp(0.0, 1.0)
}

/// Return whether the effective studio surface opacity is below the frosted glass cutoff.
pub(super) fn is_frosted_opacity(cfg: &ActiveThemeConfig) -> bool {
    effective_studio_opacity(cfg) < FROSTED_OPACITY_THRESHOLD
}

/// Compute the `opacity_override` written when toggling frosted glass translucency.
///
/// Enabling frosted mode on an opaque preset (`studio_opacity >= 0.99`) forces a calibrated
/// `0.92` override so backdrop blur becomes visible; on translucent presets it restores `None`.
/// Disabling frosted mode always writes `Some(1.0)` for solid opaque panels.
pub(super) fn resolve_frosted_opacity_override(preset_id: &str, frosted: bool) -> Option<f32> {
    if frosted {
        let preset_opaque = niridesk_design::find_preset(preset_id)
            .is_some_and(|p| p.elevation.studio_opacity >= FROSTED_OPACITY_THRESHOLD);
        if preset_opaque {
            Some(OPAQUE_PRESET_FROST_OVERRIDE)
        } else {
            None
        }
    } else {
        Some(1.0)
    }
}

/// Resolve the sibling `conf/desktop-settings.kdl` path relative to the active Niri root config.
pub(super) fn desktop_settings_path(niri_root_config: &Path) -> PathBuf {
    let base = niri_root_config.parent().unwrap_or_else(|| {
        if niri_root_config.is_absolute() {
            Path::new("/")
        } else {
            Path::new(".")
        }
    });
    base.join("conf/desktop-settings.kdl")
}

/// Return the localized tooltip describing each [`RailStyle`] option.
pub(super) fn rail_style_tooltip(style: RailStyle, loc: UiLocale) -> &'static str {
    match (style, loc) {
        (RailStyle::FloatingIslands, UiLocale::ZhCn) => {
            "多段独立毛玻璃悬浮岛，岛间完全透出原始壁纸并支持穿透点击"
        }
        (RailStyle::UnifiedSpine, UiLocale::ZhCn) => "传统三段式连续通栏边条",
        (RailStyle::FloatingIslands, UiLocale::EnUs) => {
            "Independent floating glass islands exposing raw wallpaper between segments"
        }
        (RailStyle::UnifiedSpine, UiLocale::EnUs) => "Classic continuous full-edge spine bar",
    }
}

/// Return the localized status badge text reflecting frosted translucency state.
pub(super) fn frosted_badge_label(loc: UiLocale, frosted: bool) -> &'static str {
    if frosted {
        tr(loc, "毛玻璃已开启", "Frosted Active")
    } else {
        tr(loc, "纯净不透明", "Solid Opaque")
    }
}

/// Format the concise single-language summary caption for the active shell layout settings.
pub(super) fn format_layout_summary(cfg: &ActiveThemeConfig) -> String {
    let raw_pct = (effective_studio_opacity(cfg) * 100.0).round();
    let op_pct = if raw_pct == 0.0 { 0.0 } else { raw_pct };
    match cfg.locale {
        UiLocale::ZhCn => format!(
            "侧栏形态：{} · 遥测岛：{} · 停靠：{} · 圆角：{} · 动画：{} · 不透明度：{op_pct:.0}%",
            cfg.rail_style.label(cfg.locale),
            if cfg.rail_show_telemetry {
                "显示"
            } else {
                "隐藏"
            },
            cfg.rail_edge.label(cfg.locale),
            cfg.resolved.corner_profile.label(cfg.locale),
            if cfg.reduced_motion {
                "减弱"
            } else {
                "标准"
            }
        ),
        UiLocale::EnUs => format!(
            "Rail: {} · Telemetry: {} · Dock: {} · Corners: {} · Motion: {} · Opacity: {op_pct:.0}%",
            cfg.rail_style.label(cfg.locale),
            if cfg.rail_show_telemetry {
                "Shown"
            } else {
                "Hidden"
            },
            cfg.rail_edge.label(cfg.locale),
            cfg.resolved.corner_profile.label(cfg.locale),
            if cfg.reduced_motion {
                "Reduced"
            } else {
                "Standard"
            }
        ),
    }
}

/// Return the localized success message after toggling Niri compositor animations.
pub(super) fn niri_anim_result_message(loc: UiLocale, enabled: bool) -> &'static str {
    if enabled {
        tr(
            loc,
            "已开启 Niri 合成器窗口与工作区动画。",
            "Enabled Niri compositor window and workspace animations.",
        )
    } else {
        tr(
            loc,
            "已关闭 Niri 合成器窗口与工作区动画。",
            "Disabled Niri compositor window and workspace animations.",
        )
    }
}

/// Format the localized error message when updating `conf/desktop-settings.kdl` fails.
///
/// Strips control and Unicode Bidi/invisible format characters and bounds output length so
/// callers cannot accidentally render spoofed or multi-line diagnostics.
pub(super) fn niri_anim_error_message(loc: UiLocale, err: &dyn fmt::Display) -> String {
    let clean = sanitize_single_line(&err.to_string(), MAX_ERROR_DISPLAY_CHARS);
    match loc {
        UiLocale::ZhCn => format!("更新 Niri 动画配置失败：{clean}"),
        UiLocale::EnUs => format!("Failed updating Niri animations: {clean}"),
    }
}
