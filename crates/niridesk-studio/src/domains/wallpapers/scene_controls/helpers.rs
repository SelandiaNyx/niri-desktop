//! Pure formatting and RGB-tuple parsing helpers for `scene_controls`.
//!
//! - **What this file owns**: Stateless string/numeric/color helpers with zero GTK dependencies.
//! - **Explicitly does NOT touch**: `wallpaper.json` persistence, IPC, or UI widget trees.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;

pub(super) fn format_scene_layer_badge(is_bottom: bool, mouse_on: bool, locale: UiLocale) -> &'static str {
    match (is_bottom, mouse_on, locale) {
        (true, true, UiLocale::ZhCn) => "底部交互层 · X-Ray 鼠标可用",
        (true, false, UiLocale::ZhCn) => "底部交互层 · 鼠标交互已关闭",
        (false, _, UiLocale::ZhCn) => "背景概览层 · 不接收桌面鼠标",
        (true, true, UiLocale::EnUs) => "Bottom Layer · X-Ray Active",
        (true, false, UiLocale::EnUs) => "Bottom Layer · Mouse Disabled",
        (false, _, UiLocale::EnUs) => "Background Layer · No Pointer",
    }
}

/// Normalized bounds for a dynamic `project.json` slider so `clamp` and GTK adjustments never
/// panic or propagate `NaN`/`±Inf`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct SceneSliderBounds {
    pub(super) min: f64,
    pub(super) max: f64,
    pub(super) adj_max: f64,
    pub(super) step: f64,
    pub(super) default: f64,
}

/// Sanitizes `(min, max, step, default)` for a dynamic scene slider.
pub(super) fn sanitize_scene_slider_bounds(
    min: f64,
    max: f64,
    step: f64,
    default: f64,
    precision: usize,
) -> SceneSliderBounds {
    let safe_step = if step.is_finite() && step > 0.0 {
        step
    } else {
        10_f64.powi(-(precision.min(4) as i32))
    };
    let (lo, hi) = match (min.is_finite(), max.is_finite()) {
        (true, true) => {
            if min <= max {
                (min, max)
            } else {
                (max, min)
            }
        }
        (true, false) => {
            let hi = min + safe_step;
            (min, if hi.is_finite() { hi } else { f64::MAX })
        }
        (false, true) => {
            let lo = max - safe_step;
            (if lo.is_finite() { lo } else { -f64::MAX }, max)
        }
        (false, false) => (0.0, 1.0),
    };
    let stepped = lo + safe_step;
    let min_adj = if stepped.is_finite() {
        if stepped > lo {
            stepped
        } else if lo < f64::MAX {
            lo.next_up()
        } else {
            f64::MAX
        }
    } else {
        f64::MAX
    };
    let adj_max = hi.max(min_adj);
    let safe_default = if default.is_finite() {
        default.clamp(lo, hi)
    } else {
        lo
    };
    SceneSliderBounds {
        min: lo,
        max: hi,
        adj_max,
        step: safe_step,
        default: safe_default,
    }
}

/// Clamps a dynamic scene slider reading into `[min, max]`, falling back on `NaN`/`±Inf` or
/// invalid bounds.
pub(super) fn clamp_scene_slider_value(raw: f64, min: f64, max: f64, fallback: f64) -> f64 {
    let (lo, hi) = if min.is_finite() && max.is_finite() {
        if min <= max { (min, max) } else { (max, min) }
    } else {
        (0.0, 1.0)
    };
    if raw.is_finite() {
        raw.clamp(lo, hi)
    } else if fallback.is_finite() {
        fallback.clamp(lo, hi)
    } else {
        lo
    }
}

pub(super) fn format_scene_slider_value(v: f64, precision: usize) -> String {
    if !v.is_finite() {
        return "0".to_string();
    }
    if precision == 0 {
        let rounded = v.round();
        if rounded == 0.0 {
            "0".to_string()
        } else if rounded.abs() < 1e15 {
            format!("{}", rounded as i64)
        } else {
            format!("{rounded:.0}")
        }
    } else {
        let s = format!("{v:.precision$}");
        let trimmed = s.trim_end_matches('0').trim_end_matches('.');
        if trimmed.is_empty() || trimmed == "-0" {
            "0".to_string()
        } else {
            trimmed.to_string()
        }
    }
}

pub(super) fn parse_lwe_rgb_tuple_strict(raw: &str) -> Option<(f64, f64, f64)> {
    let trimmed = raw.trim();
    if let Some(hex) = trimmed.strip_prefix('#') {
        if hex.len() == 6 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            return Some((
                f64::from(r) / 255.0,
                f64::from(g) / 255.0,
                f64::from(b) / 255.0,
            ));
        }
        return None;
    }
    let parts: Vec<f64> = trimmed
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .map(|s| s.parse::<f64>().ok())
        .collect::<Option<Vec<f64>>>()?;
    if parts.len() != 3 || !parts.iter().all(|v| v.is_finite() && *v >= 0.0 && *v <= 255.0) {
        return None;
    }
    let norm_zero = |v: f64| if v == 0.0 { 0.0 } else { v };
    let (mut r, mut g, mut b) = (norm_zero(parts[0]), norm_zero(parts[1]), norm_zero(parts[2]));
    if r > 1.0 || g > 1.0 || b > 1.0 {
        // Reject ambiguous mixed-scale tuples (e.g. `0.5, 0.5, 2`) and near-unit fractional
        // typos (e.g. `1.0001 0 0`) rather than silently dividing normalized channels by 255.
        let has_unit_frac = [r, g, b].into_iter().any(|v| v > 0.0 && v < 1.0);
        let has_near_one_frac = [r, g, b]
            .into_iter()
            .any(|v| v > 1.0 && v < 2.0 && v.fract() != 0.0);
        if has_unit_frac || has_near_one_frac {
            return None;
        }
        r /= 255.0;
        g /= 255.0;
        b /= 255.0;
    }
    Some((
        norm_zero(r.clamp(0.0, 1.0)),
        norm_zero(g.clamp(0.0, 1.0)),
        norm_zero(b.clamp(0.0, 1.0)),
    ))
}

pub(super) fn parse_lwe_rgb_tuple(raw: &str) -> (f64, f64, f64) {
    parse_lwe_rgb_tuple_strict(raw).unwrap_or((0.5, 0.6, 0.8))
}

pub(super) fn format_signed_percent(pct: i32) -> String {
    if pct > 0 {
        format!("+{pct}%")
    } else {
        format!("{pct}%")
    }
}

pub(super) fn scene_preview_fallback_notice(locale: UiLocale) -> &'static str {
    tr(
        locale,
        "创意工坊动态场景当前自动以高清静态预览图展示；高清视频壁纸由原生 niridesk-wallpaperd 硬件加速驱动。",
        "Workshop scene items gracefully use static preview fallback; video wallpapers run on the native niridesk-wallpaperd GPU daemon.",
    )
}
