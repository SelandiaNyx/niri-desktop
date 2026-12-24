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

pub(super) fn format_scene_slider_value(v: f64, precision: usize) -> String {
    if precision == 0 {
        format!("{}", v.round() as i64)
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
    let (mut r, mut g, mut b) = (parts[0], parts[1], parts[2]);
    if r > 1.0 || g > 1.0 || b > 1.0 {
        r /= 255.0;
        g /= 255.0;
        b /= 255.0;
    }
    Some((r.clamp(0.0, 1.0), g.clamp(0.0, 1.0), b.clamp(0.0, 1.0)))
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
