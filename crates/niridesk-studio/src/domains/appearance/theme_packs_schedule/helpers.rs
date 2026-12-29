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
    MIN_HUE_NUDGE_DEG, PolarState, THEME_PACK_SCHEMA_VERSION, ThemePack, evaluate_schedule,
    format_hhmm, tr,
};
use niridesk_ipc::UiLocale;

use crate::domains::DomainCoordinator;
use crate::domains::sanitize::sanitize_single_line;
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

/// Returns `Ok((day_min, night_min))` when day and night switch minutes differ, or
/// `Err((prev_day, prev_night))` while a draft still has equal times.
pub(super) fn resolve_fixed_clock_update(
    prev_day: u16,
    prev_night: u16,
    day_h: f64,
    day_m: f64,
    night_h: f64,
    night_m: f64,
) -> Result<(u16, u16), (u16, u16)> {
    let (ds, ns) = compute_fixed_clock_minutes(day_h, day_m, night_h, night_m);
    if ds != ns {
        Ok((ds, ns))
    } else {
        Err((prev_day, prev_night))
    }
}

const MAX_TOAST_CHARS: usize = 240;

pub(super) fn sanitize_pack_display_name(raw: &str) -> String {
    // Reuses `niridesk_sys::text_sanitize::sanitize_single_line` verbatim (`usize::MAX` disables
    // truncation since `raw.len() <= usize::MAX`).
    sanitize_single_line(raw, usize::MAX)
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

#[cfg(test)]
pub(super) fn format_schedule_preview(schedule: &DayNightSchedule, loc: UiLocale) -> String {
    format_schedule_preview_at(schedule, loc, 720, 110)
}

pub(super) fn format_schedule_preview_at(
    schedule: &DayNightSchedule,
    loc: UiLocale,
    now_min: u16,
    doy: u16,
) -> String {
    let ev = evaluate_schedule(schedule, now_min, doy);
    match schedule {
        DayNightSchedule::Off => {
            tr(loc, "当前未启用自动切换", "Automatic switching is off").to_string()
        }
        _ => match ev.polar_state {
            PolarState::PolarDay => tr(
                loc,
                "极昼区间：建议保持浅色模式",
                "Polar day · Light suggested",
            )
            .to_string(),
            PolarState::PolarNight => tr(
                loc,
                "极夜区间：建议保持深色模式",
                "Polar night · Dark suggested",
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
                            format!(
                                "当前建议：{target_txt} · 下次 {hhmm} 切换为{next_txt}（{hrs} 小时 {mins} 分钟后）"
                            )
                        }
                        UiLocale::EnUs => {
                            format!(
                                "Now: {target_txt} · Next {next_txt} at {hhmm} (in {hrs}h {mins}m)"
                            )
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
    let clean = sanitize_single_line(&msg, MAX_TOAST_CHARS);
    let toast = libadwaita::Toast::builder()
        .title(&clean)
        .use_markup(false)
        .timeout(timeout)
        .build();
    coord.present_toast(toast);
}
