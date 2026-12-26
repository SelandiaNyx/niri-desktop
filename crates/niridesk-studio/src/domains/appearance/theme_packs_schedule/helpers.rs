//! Pure conversion, finite-number clamping, Bidi/control sanitization, and preview helpers
//! for `theme_packs_schedule`.
//!
//! - **What this file owns**: `clamp_finite`, `compute_fixed_clock_minutes`,
//!   `sanitize_pack_display_name`, `pack_from_active_cfg`, `apply_imported_pack_to_theme_state`,
//!   `format_schedule_preview`, and `toast_msg`.
//! - **Explicitly does NOT own**: GTK dialog wiring (`pack_actions.rs`) or scheduler widgets
//!   (`schedule_ui.rs`).

use niridesk_design::{
    ColorMode, DayNightSchedule, MAX_CHROMA_SCALE, MAX_HUE_NUDGE_DEG, MIN_CHROMA_SCALE,
    MIN_HUE_NUDGE_DEG, PolarState, THEME_PACK_SCHEMA_VERSION, ThemePack,
    current_local_minute_and_doy, evaluate_schedule, format_hhmm, tr,
};
use niridesk_ipc::UiLocale;

use crate::domains::DomainCoordinator;
use crate::domains::sanitize::is_bidi_or_invisible_format;
use crate::runtime::ActiveThemeConfig;

pub(super) fn clamp_finite(val: f64, lo: f64, hi: f64, fallback: f64) -> f64 {
    let (min, max) = match (lo.is_finite(), hi.is_finite()) {
        (true, true) if lo <= hi => (lo, hi),
        (true, true) => (hi, lo),
        (true, false) => (lo, lo),
        (false, true) => (hi, hi),
        (false, false) => {
            return if fallback.is_finite() {
                fallback
            } else if val.is_finite() {
                val
            } else {
                0.0
            };
        }
    };
    if val.is_finite() {
        val.clamp(min, max)
    } else if fallback.is_finite() {
        fallback.clamp(min, max)
    } else {
        min
    }
}

pub(super) fn compute_fixed_clock_minutes(
    day_h: f64,
    day_m: f64,
    night_h: f64,
    night_m: f64,
) -> (u16, u16) {
    let dh = clamp_finite(day_h, 0.0, 23.0, 7.0).round() as u16;
    let dm = clamp_finite(day_m, 0.0, 59.0, 0.0).round() as u16;
    let nh = clamp_finite(night_h, 0.0, 23.0, 19.0).round() as u16;
    let nm = clamp_finite(night_m, 0.0, 59.0, 0.0).round() as u16;
    (dh * 60 + dm, nh * 60 + nm)
}

const MAX_TOAST_CHARS: usize = 240;

fn sanitize_single_line(raw: &str, max_chars: Option<usize>) -> String {
    if max_chars == Some(0) {
        return String::new();
    }
    let cap = max_chars.map_or(raw.len(), |m| raw.len().min(m.saturating_mul(4)));
    let mut out = String::with_capacity(cap);
    let mut out_len = 0_usize;
    let mut pending_space = false;
    let mut truncated = false;
    for ch in raw.chars() {
        // Collapse CR/LF/TAB and Unicode whitespace before `is_control()` so words never fuse.
        if ch.is_whitespace() {
            if out_len > 0 {
                pending_space = true;
            }
            continue;
        }
        if ch.is_control() || is_bidi_or_invisible_format(ch) {
            continue;
        }
        let need = usize::from(pending_space) + 1;
        if max_chars.is_some_and(|m| out_len.saturating_add(need) > m) {
            truncated = true;
            break;
        }
        if pending_space {
            out.push(' ');
            out_len += 1;
            pending_space = false;
        }
        out.push(ch);
        out_len += 1;
    }
    if let (true, Some(max_c)) = (truncated, max_chars) {
        while out_len >= max_c && out.pop().is_some() {
            out_len -= 1;
        }
        while out.ends_with(' ') {
            out.pop();
        }
        out.push('…');
    }
    out
}

pub(super) fn sanitize_pack_display_name(raw: &str) -> String {
    sanitize_single_line(raw, None)
}

pub(super) fn pack_from_active_cfg(cfg: &ActiveThemeConfig) -> ThemePack {
    let raw_opacity = cfg
        .opacity_override
        .unwrap_or(cfg.resolved.elevation.rail_opacity);
    ThemePack {
        schema_version: THEME_PACK_SCHEMA_VERSION.to_string(),
        name: cfg.resolved.label(UiLocale::EnUs).to_string(),
        author: "Local".to_string(),
        mode: cfg.mode,
        dynamic_variant: cfg.dynamic_variant,
        seed_hex: cfg.effective_seed_rgb().to_hex(),
        optical_frost_ring: cfg.effective_optical_frost_ring(),
        corner_profile: cfg.resolved.corner_profile,
        glass_opacity: clamp_finite(f64::from(raw_opacity), 0.65, 1.0, 0.85) as f32,
        font_scale: clamp_finite(f64::from(cfg.font_scale), 0.85, 1.35, 1.0) as f32,
        // Clamp in `f64` after widening so `f32` boundary rounding (e.g. `1.35_f32 as f64 > 1.35_f64`)
        // can never emit a `ThemePack` rejected by `validate_theme_pack`.
        hue_nudge_deg: cfg
            .hue_nudge_deg
            .filter(|v| v.is_finite())
            .map(|v| clamp_finite(f64::from(v), MIN_HUE_NUDGE_DEG, MAX_HUE_NUDGE_DEG, 0.0)),
        chroma_scale: cfg
            .chroma_scale
            .filter(|v| v.is_finite())
            .map(|v| clamp_finite(f64::from(v), MIN_CHROMA_SCALE, MAX_CHROMA_SCALE, 1.0)),
    }
}

pub(super) fn apply_imported_pack_to_theme_state(st: &mut ActiveThemeConfig, pack: &ThemePack) {
    st.mode = pack.mode;
    st.dynamic_variant = pack.dynamic_variant;
    st.wallpaper_seed = Some(pack.seed_hex.clone());
    st.hue_nudge_deg = pack.hue_nudge_deg.filter(|v| v.is_finite()).map(|v| {
        (v as f32).clamp(
            niridesk_design::MIN_HUE_NUDGE_DEG as f32,
            niridesk_design::MAX_HUE_NUDGE_DEG as f32,
        )
    });
    st.chroma_scale = pack.chroma_scale.filter(|v| v.is_finite()).map(|v| {
        (v as f32).clamp(
            niridesk_design::MIN_CHROMA_SCALE as f32,
            niridesk_design::MAX_CHROMA_SCALE as f32,
        )
    });
    st.dynamic_palette_active = true;
    st.optical_frost_ring = Some(pack.optical_frost_ring);
    st.corner_override = Some(pack.corner_profile);
    st.opacity_override = Some(clamp_finite(f64::from(pack.glass_opacity), 0.65, 1.0, 0.85) as f32);
    st.font_scale = clamp_finite(f64::from(pack.font_scale), 0.85, 1.35, 1.0) as f32;
}

pub(super) fn format_schedule_preview(schedule: &DayNightSchedule, loc: UiLocale) -> String {
    let (now_min, doy) = current_local_minute_and_doy();
    let ev = evaluate_schedule(schedule, now_min, doy);
    match schedule {
        DayNightSchedule::Off => tr(loc, "当前未启用自动切换", "Automatic switching is off").to_string(),
        _ => match ev.polar_state {
            PolarState::PolarDay => tr(
                loc,
                "极昼区间：建议保持浅色模式",
                "Polar day: Light polarity active",
            )
            .to_string(),
            PolarState::PolarNight => tr(
                loc,
                "极夜区间：建议保持深色模式",
                "Polar night: Dark polarity active",
            )
            .to_string(),
            PolarState::Normal => {
                let target_txt = match ev.target_mode {
                    Some(ColorMode::Light) => tr(loc, "浅色", "Light"),
                    Some(ColorMode::Dark) => tr(loc, "深色", "Dark"),
                    None => tr(loc, "未定", "Unset"),
                };
                if let (Some(next_min), Some(next_mode), Some(delta)) = (
                    ev.next_transition_min,
                    ev.next_transition_mode,
                    ev.minutes_until_transition,
                ) {
                    let next_txt = match next_mode {
                        ColorMode::Light => tr(loc, "浅色", "Light"),
                        ColorMode::Dark => tr(loc, "深色", "Dark"),
                    };
                    let hhmm = format_hhmm(next_min);
                    let hrs = delta / 60;
                    let mins = delta % 60;
                    match loc {
                        UiLocale::ZhCn => {
                            format!("当前建议：{target_txt} · 下次 {hhmm} 切换为{next_txt}（{hrs} 小时 {mins} 分钟后）")
                        }
                        UiLocale::EnUs => {
                            format!("Now: {target_txt} · Next {next_txt} at {hhmm} (in {hrs}h {mins}m)")
                        }
                    }
                } else {
                    target_txt.to_string()
                }
            }
        },
    }
}

pub(super) fn toast_msg(coord: &DomainCoordinator, msg: String, timeout: u32) {
    let clean = sanitize_single_line(&msg, Some(MAX_TOAST_CHARS));
    let toast = libadwaita::Toast::builder()
        .title(&clean)
        .use_markup(false)
        .timeout(timeout)
        .build();
    coord.present_toast(toast);
}
