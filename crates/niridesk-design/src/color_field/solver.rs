//! Constant-hue OKLCH WCAG AAA + APCA theme solver, ANSI corridor harmonizer, and
//! dual-polarity theme synthesis.

use super::variants::{
    DynamicThemeRequest, DynamicVariant, MAX_CHROMA_SCALE, MIN_CHROMA_SCALE,
    format_dynamic_preset_id, nudge_and_scale_seed, variant_profile,
};
use crate::apca::{APCA_STRONG_BODY_LC, apca_abs_lc};
use crate::contrast::{AnsiPalette, Rgb, WCAG_AA_NORMAL, WCAG_AAA_NORMAL};
use crate::i18n::UiLocale;
use crate::presets::default_preset;
use crate::tokens::{
    ColorMode, CornerProfile, EyeCareMode, MAX_FONT_SCALE, MAX_OPACITY_OVERRIDE, MIN_FONT_SCALE,
    MIN_OPACITY_OVERRIDE, ResolvedTheme, SemanticRoles,
};

/// Solve a constant-hue OKLCH foreground color achieving `>= min_wcag` against every surface in
/// `surfaces` (and pushing gently toward `target_apca` when reachable), falling back cleanly to
/// `pole` only if the chromatic hue cannot physically satisfy the threshold.
fn solve_oklch_contrast(
    base_l: f64,
    base_c: f64,
    hue_deg: f64,
    surfaces: &[Rgb],
    dark_mode: bool,
    min_wcag: f64,
    target_apca: f64,
) -> Rgb {
    let pole = if dark_mode { Rgb::WHITE } else { Rgb::BLACK };
    let meets_wcag = |rgb: Rgb| surfaces.iter().all(|&s| rgb.contrast_ratio(s) >= min_wcag);
    let meets_both = |rgb: Rgb| {
        meets_wcag(rgb)
            && surfaces
                .iter()
                .all(|&s| apca_abs_lc(rgb, s) >= target_apca)
    };

    let initial = Rgb::from_oklch(base_l, base_c, hue_deg);
    if meets_both(initial) {
        return initial;
    }

    // Try constant-hue lightness binary search first, tapering chroma in 10% steps if needed.
    for step in 0..=8 {
        let c = base_c * (1.0 - f64::from(step) * 0.11).max(0.0);
        let candidate_search = |strict_apca: bool| -> Option<Rgb> {
            let check = |rgb: Rgb| {
                if strict_apca {
                    meets_both(rgb)
                } else {
                    meets_wcag(rgb)
                }
            };
            let extreme_l = if dark_mode { 0.995 } else { 0.005 };
            if !check(Rgb::from_oklch(extreme_l, c, hue_deg)) {
                return None;
            }
            let (mut lo, mut hi) = if dark_mode {
                (base_l.clamp(0.05, 0.99), 0.995)
            } else {
                (0.005, base_l.clamp(0.01, 0.95))
            };
            let mut best = Rgb::from_oklch(extreme_l, c, hue_deg);
            for _ in 0..16 {
                let mid = (lo + hi) * 0.5;
                let probe = Rgb::from_oklch(mid, c, hue_deg);
                if check(probe) {
                    best = probe;
                    if dark_mode {
                        hi = mid;
                    } else {
                        lo = mid;
                    }
                } else if dark_mode {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            Some(best)
        };

        if let Some(rgb) = candidate_search(true) {
            return rgb;
        }
        if let Some(rgb) = candidate_search(false) {
            return rgb;
        }
    }

    let mut fallback = initial;
    for &s in surfaces {
        fallback = fallback.enforce_contrast(pole, s, min_wcag);
    }
    fallback
}

/// Harmonize a canonical semantic ANSI hue (`red`/`green`/`yellow`/`blue`/`magenta`/`cyan`)
/// 18% toward the wallpaper seed in OKLab while strictly locking hue within `±12°` of its
/// canonical corridor and guaranteeing WCAG AAA `>= 7.0:1` on `bg` & `surface_high`.
fn derive_corridor_ansi_slot(
    canonical_hue_deg: f64,
    seed: Rgb,
    dark_mode: bool,
    bg: Rgb,
    surface_high: Rgb,
    monochrome: bool,
) -> Rgb {
    if monochrome {
        return solve_oklch_contrast(
            if dark_mode { 0.80 } else { 0.34 },
            0.0,
            canonical_hue_deg,
            &[bg, surface_high],
            dark_mode,
            WCAG_AAA_NORMAL,
            75.0,
        );
    }
    let base_l = if dark_mode { 0.74 } else { 0.42 };
    let base_c = if dark_mode { 0.145 } else { 0.155 };
    let canonical = Rgb::from_oklch(base_l, base_c, canonical_hue_deg);
    let harmonized = canonical.mix(seed, 0.18);
    let (hl, hc, hh) = harmonized.to_oklch();

    // Clamp hue drift to strictly `<= ±12°` around canonical corridor.
    let mut delta = (hh - canonical_hue_deg).rem_euclid(360.0);
    if delta > 180.0 {
        delta -= 360.0;
    }
    let locked_h = (canonical_hue_deg + delta.clamp(-12.0, 12.0)).rem_euclid(360.0);
    let locked_c = hc.clamp(0.09, 0.18);
    solve_oklch_contrast(
        hl.clamp(0.20, 0.88),
        locked_c,
        locked_h,
        &[bg, surface_high],
        dark_mode,
        WCAG_AAA_NORMAL,
        75.0,
    )
}

fn apply_eye_care_rgb(rgb: Rgb, mode: ColorMode, eye_care: EyeCareMode) -> Rgb {
    match eye_care {
        EyeCareMode::Standard => rgb,
        EyeCareMode::Comfort => {
            let warm = if mode.is_dark() {
                Rgb::hex("#f0dec0")
            } else {
                Rgb::hex("#f7ecd6")
            };
            rgb.mix(warm, if mode.is_dark() { 0.04 } else { 0.05 })
        }
        EyeCareMode::NightWarm => {
            let warm = if mode.is_dark() {
                Rgb::hex("#e8b878")
            } else {
                Rgb::hex("#f3ddb4")
            };
            rgb.mix(warm, if mode.is_dark() { 0.10 } else { 0.11 })
        }
    }
}

/// Synthesize a complete, contrast-verified dynamic [`ResolvedTheme`] from a wallpaper seed color.
pub fn resolve_dynamic_theme(req: &DynamicThemeRequest) -> ResolvedTheme {
    resolve_dynamic_theme_inner(req, 1.0)
}

/// Solve a dynamic theme with fine OKLCH hue nudge (`-30.0..=30.0`) and chroma multiplier
/// (`0.50..=1.35`) while strictly preserving the WCAG 2.1 AAA `>= 7.0:1` primary ink invariant.
#[allow(clippy::too_many_arguments)]
pub fn solve_dynamic_theme_tuned(
    seed: Rgb,
    variant: DynamicVariant,
    mode: ColorMode,
    eye_care: EyeCareMode,
    corner: CornerProfile,
    hue_nudge_deg: f64,
    chroma_scale: f64,
    optical_frost_ring: bool,
) -> ResolvedTheme {
    let safe_scale = if chroma_scale.is_finite() {
        chroma_scale.clamp(MIN_CHROMA_SCALE, MAX_CHROMA_SCALE)
    } else {
        1.0
    };
    let tuned_seed = nudge_and_scale_seed(seed, hue_nudge_deg, safe_scale);
    let req = DynamicThemeRequest {
        seed: tuned_seed,
        variant,
        mode,
        eye_care,
        corner_profile: corner,
        reduced_motion: false,
        opacity_override: None,
        font_scale: None,
        optical_frost_ring,
    };
    resolve_dynamic_theme_inner(&req, safe_scale)
}

fn resolve_dynamic_theme_inner(req: &DynamicThemeRequest, chroma_scale: f64) -> ResolvedTheme {
    let base_preset = default_preset();
    let prof = variant_profile(req.variant);
    let dark = req.mode.is_dark();
    let ink_pole = if dark { Rgb::WHITE } else { Rgb::BLACK };
    let safe_scale = if chroma_scale.is_finite() {
        chroma_scale.clamp(MIN_CHROMA_SCALE, MAX_CHROMA_SCALE)
    } else {
        1.0
    };

    let (_sl, sc, sh) = req.seed.to_oklch();
    let base_hue = if prof.monochrome || sc < 0.015 {
        205.0
    } else {
        sh
    };
    let surf_c = if dark {
        prof.surface_chroma_dark * safe_scale
    } else {
        prof.surface_chroma_light * safe_scale
    };

    // 6-tier perceptually monotonic elevation ladder (`sunken < bg < low < card < high < highest`).
    let raw_tiers = if dark {
        [
            Rgb::from_oklch(0.145, surf_c * 0.90, base_hue),
            Rgb::from_oklch(0.178, surf_c, base_hue),
            Rgb::from_oklch(0.205, surf_c * 1.05, base_hue),
            Rgb::from_oklch(0.232, surf_c * 1.10, base_hue),
            Rgb::from_oklch(0.272, surf_c * 1.12, base_hue),
            Rgb::from_oklch(0.315, surf_c * 1.08, base_hue),
        ]
    } else {
        [
            Rgb::from_oklch(0.870, surf_c * 1.10, base_hue),
            Rgb::from_oklch(0.904, surf_c * 1.00, base_hue),
            Rgb::from_oklch(0.928, surf_c * 0.90, base_hue),
            Rgb::from_oklch(0.952, surf_c * 0.78, base_hue),
            Rgb::from_oklch(0.974, surf_c * 0.55, base_hue),
            Rgb::from_oklch(0.992, surf_c * 0.25, base_hue),
        ]
    };

    let mut tiers = raw_tiers.map(|c| apply_eye_care_rgb(c, req.mode, req.eye_care));
    // Guarantee strict ascending luminance across all 6 tiers even under NightWarm eye-care tinting.
    for i in 1..tiers.len() {
        let prev_l = tiers[i - 1].relative_luminance();
        let mut cur = tiers[i];
        let mut guard = 0;
        while cur.relative_luminance() <= prev_l + 0.004 && guard < 12 {
            cur = cur.mix(Rgb::WHITE, 0.14);
            guard += 1;
        }
        tiers[i] = cur;
    }
    let [
        surface_sunken,
        background,
        surface_low,
        surface_card,
        surface_high,
        surface_highest,
    ] = tiers;

    let mut elevation = base_preset.elevation;
    let sanitized_opacity = req
        .opacity_override
        .filter(|v| v.is_finite())
        .map(|v| v.clamp(MIN_OPACITY_OVERRIDE, MAX_OPACITY_OVERRIDE));
    if let Some(op) = sanitized_opacity {
        let deck_delta =
            (base_preset.elevation.deck_opacity - base_preset.elevation.rail_opacity).max(0.0);
        let studio_delta =
            (base_preset.elevation.studio_opacity - base_preset.elevation.rail_opacity).max(0.0);
        let osd_delta =
            (base_preset.elevation.osd_opacity - base_preset.elevation.rail_opacity).max(0.0);
        elevation.rail_opacity = op;
        elevation.deck_opacity =
            (op + deck_delta).clamp(MIN_OPACITY_OVERRIDE, MAX_OPACITY_OVERRIDE);
        elevation.studio_opacity =
            (op + studio_delta).clamp(MIN_OPACITY_OVERRIDE, MAX_OPACITY_OVERRIDE);
        elevation.osd_opacity = (op + osd_delta).clamp(MIN_OPACITY_OVERRIDE, MAX_OPACITY_OVERRIDE);
        elevation.terminal_opacity = op;
    }

    let worst_wallpaper = if dark { Rgb::WHITE } else { Rgb::BLACK };
    let worst_glass_card =
        surface_card.composite_over_srgb(f64::from(elevation.rail_opacity), worst_wallpaper);

    let all_opaque_and_glass = [
        surface_sunken,
        background,
        surface_low,
        surface_card,
        surface_high,
        surface_highest,
        worst_glass_card,
    ];

    let ink_c = if prof.monochrome { 0.0 } else { 0.012 };
    let ink = solve_oklch_contrast(
        if dark { 0.94 } else { 0.18 },
        ink_c,
        base_hue,
        &all_opaque_and_glass,
        dark,
        WCAG_AAA_NORMAL,
        APCA_STRONG_BODY_LC,
    );

    let ink_secondary = solve_oklch_contrast(
        if dark { 0.84 } else { 0.28 },
        ink_c * 1.1,
        base_hue,
        &[background, surface_card, surface_high],
        dark,
        WCAG_AAA_NORMAL,
        75.0,
    )
    .enforce_contrast(ink_pole, worst_glass_card, WCAG_AA_NORMAL);

    let ink_muted = solve_oklch_contrast(
        if dark { 0.72 } else { 0.40 },
        ink_c * 1.2,
        base_hue,
        &[
            background,
            surface_card,
            surface_high,
            surface_highest,
            worst_glass_card,
        ],
        dark,
        WCAG_AA_NORMAL,
        60.0,
    );

    // Accent & secondary in OKLCH with constant-hue WCAG AA + APCA enforcement.
    let accent_c = if prof.monochrome {
        0.0
    } else {
        (sc.clamp(prof.accent_chroma_min, prof.accent_chroma_max) * safe_scale).clamp(0.0, 0.30)
    };
    let accent_l = if dark { 0.76 } else { 0.44 };
    let accent = solve_oklch_contrast(
        accent_l,
        accent_c,
        base_hue,
        &[surface_card, background, surface_high],
        dark,
        WCAG_AA_NORMAL,
        60.0,
    );
    let accent_hover = accent
        .mix(ink_pole, 0.16)
        .enforce_contrast(ink_pole, surface_card, WCAG_AA_NORMAL);
    let on_accent = accent.ideal_on_color(if dark { Rgb::hex("#051316") } else { Rgb::WHITE });
    let accent_container = surface_card.mix(accent, if dark { 0.22 } else { 0.16 });
    let on_accent_container = ink.enforce_contrast(ink_pole, accent_container, WCAG_AAA_NORMAL);

    let secondary_h = (base_hue + prof.secondary_hue_shift).rem_euclid(360.0);
    let secondary_c = if prof.monochrome {
        0.0
    } else {
        (accent_c * prof.secondary_chroma_scale).clamp(0.03, 0.24)
    };
    let secondary = solve_oklch_contrast(
        if dark { 0.75 } else { 0.43 },
        secondary_c,
        secondary_h,
        &[surface_card, background, surface_high],
        dark,
        WCAG_AA_NORMAL,
        60.0,
    );
    let on_secondary =
        secondary.ideal_on_color(if dark { Rgb::hex("#180610") } else { Rgb::WHITE });
    let secondary_container = surface_card.mix(secondary, if dark { 0.22 } else { 0.15 });
    let on_secondary_container =
        ink.enforce_contrast(ink_pole, secondary_container, WCAG_AAA_NORMAL);

    // Semantic statuses (green/amber/red) harmonized gently while keeping strict readability.
    let guard_semantic = |hue: f64| -> Rgb {
        let base_c = if prof.monochrome { 0.0 } else { 0.15 };
        let mut c = solve_oklch_contrast(
            if dark { 0.74 } else { 0.42 },
            base_c,
            hue,
            &[surface_sunken, background, surface_card, surface_high],
            dark,
            WCAG_AA_NORMAL,
            60.0,
        );
        let danger_t = if dark { 0.18 } else { 0.10 };
        let badge_t = if dark { 0.16 } else { 0.10 };
        for _ in 0..2 {
            let danger_bg = surface_high.mix(c, danger_t);
            let badge_bg = surface_sunken.mix(c, badge_t);
            c = c
                .enforce_contrast(ink_pole, danger_bg, 4.6)
                .enforce_contrast(ink_pole, badge_bg, 4.6);
        }
        c
    };

    let success = guard_semantic(145.0);
    let on_success = success.ideal_on_color(if dark { Rgb::BLACK } else { Rgb::WHITE });
    let warning = guard_semantic(82.0);
    let on_warning = warning.ideal_on_color(if dark { Rgb::BLACK } else { Rgb::WHITE });
    let error = guard_semantic(25.0);
    let on_error = error.ideal_on_color(if dark { Rgb::BLACK } else { Rgb::WHITE });

    let hairline = ink.composite_over(f64::from(elevation.hairline_alpha), surface_card);
    let hairline_strong =
        ink.composite_over(f64::from(elevation.hairline_strong_alpha), surface_card);

    // ANSI 16-color palette with 6 chromatic slots locked within ±12° canonical corridors & AAA.
    let ansi_red =
        derive_corridor_ansi_slot(27.0, req.seed, dark, background, surface_high, prof.monochrome);
    let ansi_green = derive_corridor_ansi_slot(
        145.0,
        req.seed,
        dark,
        background,
        surface_high,
        prof.monochrome,
    );
    let ansi_yellow =
        derive_corridor_ansi_slot(92.0, req.seed, dark, background, surface_high, prof.monochrome);
    let ansi_blue = derive_corridor_ansi_slot(
        258.0,
        req.seed,
        dark,
        background,
        surface_high,
        prof.monochrome,
    );
    let ansi_magenta = derive_corridor_ansi_slot(
        328.0,
        req.seed,
        dark,
        background,
        surface_high,
        prof.monochrome,
    );
    let ansi_cyan = derive_corridor_ansi_slot(
        200.0,
        req.seed,
        dark,
        background,
        surface_high,
        prof.monochrome,
    );

    let brighten = |c: Rgb| {
        c.mix(ink_pole, if dark { 0.16 } else { 0.14 })
            .enforce_contrast(ink_pole, background, WCAG_AAA_NORMAL)
    };
    let ansi = AnsiPalette {
        normal_black: if dark { surface_sunken } else { ink },
        normal_red: ansi_red,
        normal_green: ansi_green,
        normal_yellow: ansi_yellow,
        normal_blue: ansi_blue,
        normal_magenta: ansi_magenta,
        normal_cyan: ansi_cyan,
        normal_white: if dark { ink } else { background },
        bright_black: ink_muted.enforce_contrast(ink_pole, background, WCAG_AA_NORMAL),
        bright_red: brighten(ansi_red),
        bright_green: brighten(ansi_green),
        bright_yellow: brighten(ansi_yellow),
        bright_blue: brighten(ansi_blue),
        bright_magenta: brighten(ansi_magenta),
        bright_cyan: brighten(ansi_cyan),
        bright_white: if dark {
            Rgb::WHITE
        } else {
            ink_secondary.enforce_contrast(Rgb::BLACK, background, WCAG_AAA_NORMAL)
        },
    };

    let sanitized_scale = req
        .font_scale
        .filter(|v| v.is_finite())
        .map(|v| v.clamp(MIN_FONT_SCALE, MAX_FONT_SCALE))
        .unwrap_or(1.0);
    let base_size_px =
        ((base_preset.typography.base_size_px * sanitized_scale) * 10.0).round() / 10.0;
    let mono_size_pt =
        ((base_preset.typography.mono_size_pt * sanitized_scale) * 10.0).round() / 10.0;

    ResolvedTheme {
        preset_id: format_dynamic_preset_id(req.variant, req.seed),
        label_en: format!("Dynamic · {}", req.variant.label(UiLocale::EnUs)),
        label_zh: format!("动态配色 · {}", req.variant.label(UiLocale::ZhCn)),
        mode: req.mode,
        eye_care: req.eye_care,
        corner_profile: req.corner_profile,
        geometry: req.corner_profile.geometry(),
        elevation,
        ui_sans_family: base_preset.typography.ui_sans_family.to_string(),
        cjk_fallback_family: base_preset.typography.cjk_fallback_family.to_string(),
        display_family: base_preset.typography.display_family.to_string(),
        mono_family: base_preset.typography.mono_family.to_string(),
        base_size_px,
        mono_size_pt,
        font_scale: sanitized_scale,
        opacity_override: sanitized_opacity,
        icon_theme_override: None,
        optical_frost_ring: req.optical_frost_ring,
        tabular_numerals: base_preset.typography.tabular_numerals,
        headline_weight: base_preset.typography.headline_weight,
        body_weight: base_preset.typography.body_weight,
        overline_tracking_px: base_preset.typography.overline_tracking_px,
        reduced_motion: req.reduced_motion,
        roles: SemanticRoles {
            surface_sunken,
            background,
            surface_low,
            surface_card,
            surface_high,
            surface_highest,
            ink,
            ink_secondary,
            ink_muted,
            accent,
            accent_hover,
            on_accent,
            accent_container,
            on_accent_container,
            secondary,
            on_secondary,
            secondary_container,
            on_secondary_container,
            success,
            on_success,
            warning,
            on_warning,
            error,
            on_error,
            hairline,
            hairline_strong,
            ansi,
        },
    }
}

/// Resolve BOTH `(dark_theme, light_theme)` from the same [`DynamicThemeRequest`] so dual-polarity
/// cross-app writers (`write_cross_app_themes_pair`) never fall back to a static preset.
pub fn resolve_dynamic_theme_pair(req: &DynamicThemeRequest) -> (ResolvedTheme, ResolvedTheme) {
    let mut dark_req = *req;
    dark_req.mode = ColorMode::Dark;
    let mut light_req = *req;
    light_req.mode = ColorMode::Light;
    (
        resolve_dynamic_theme(&dark_req),
        resolve_dynamic_theme(&light_req),
    )
}
