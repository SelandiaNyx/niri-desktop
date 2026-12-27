//! Non-finite float clamping, CSS token sanitization, and Spatial Glass v2 GTK 4.12 CSS builder
//! for `niridesk-capture`.
//!
//! # Responsibilities
//! - Clones and sanitizes [`niridesk_design::ResolvedTheme`] float/geometry fields before calling
//!   [`niridesk_design::generate_shell_gtk4_css`] and [`niridesk_design::flatten_niridesk_css`],
//!   preventing `NaN`/`inf` from ever reaching CSS emission.
//! - Validates interpolated hex (`#RRGGBB`) and `rgba(...)` color tokens so malformed tokens can
//!   never inject CSS declarations or break GTK 4.12 stylesheet parsing.
//! - Computes polarity-aware optical metrics passed to [`super::css_templates`].
//!
//! # Non-Responsibilities
//! - Does NOT read state files from disk (`loader.rs`).
//! - Does NOT emit raw selector blocks (`css_templates.rs`).

use niridesk_design::{
    MAX_FONT_SCALE, MAX_OPACITY_OVERRIDE, MIN_FONT_SCALE, MIN_OPACITY_OVERRIDE, ResolvedTheme, Rgb,
    generate_shell_gtk4_css,
};

use super::css_templates;

/// Pre-validated, injection-safe CSS tokens interpolated into `niridesk-capture` stylesheet rules.
pub(super) struct CaptureCssMetrics {
    pub(super) toolbar_bg: String,
    pub(super) toast_bg: String,
    pub(super) pill_bg: String,
    pub(super) border_w: u16,
    pub(super) toolbar_radius: u16,
    pub(super) card_radius: u16,
    pub(super) ctrl_radius: u16,
    pub(super) accent_hex: String,
    pub(super) on_accent_hex: String,
    pub(super) ink_hex: String,
    pub(super) muted_hex: String,
    pub(super) success_hex: String,
    pub(super) on_success_hex: String,
    pub(super) on_error_hex: String,
    pub(super) glass_sheen: &'static str,
    pub(super) toolbar_shadow: String,
    pub(super) card_shadow: String,
    pub(super) ctrl_rim: &'static str,
    pub(super) danger_hover_pct: u8,
    pub(super) spine_rule: String,
    pub(super) motion_fast: &'static str,
    pub(super) meta_px: f32,
}

/// Clamp `value` into `[min, max]`, substituting `fallback` when `value` is `NaN` or infinite
/// (Rust's `f32::NaN.clamp` returns `NaN`). Swaps bounds if `min > max` and returns a finite
/// fallback if either bound is non-finite so callers can never panic.
pub(super) fn clamp_finite(value: f32, fallback: f32, min: f32, max: f32) -> f32 {
    let (lo, hi) = if min.is_finite() && max.is_finite() {
        if min <= max { (min, max) } else { (max, min) }
    } else {
        return if fallback.is_finite() { fallback } else { 0.0 };
    };
    if value.is_finite() {
        value.clamp(lo, hi)
    } else if fallback.is_finite() {
        fallback.clamp(lo, hi)
    } else {
        lo
    }
}

/// Validate a strict `#RRGGBB` CSS hex color token; falls back to `fallback` on any mismatch or
/// injection character (`;`, `{`, `}`, whitespace, etc.).
pub(super) fn safe_hex_color(raw: &str, fallback: &'static str) -> String {
    let bytes = raw.as_bytes();
    if bytes.len() == 7 && bytes[0] == b'#' && bytes[1..].iter().all(u8::is_ascii_hexdigit) {
        raw.to_string()
    } else {
        fallback.to_string()
    }
}

/// Validate a strict `rgba(r, g, b, a)` CSS color token containing only ASCII digits, `,`, `.`,
/// and spaces inside parentheses, with RGB components in `0..=255` and alpha in `0.0..=1.0`;
/// rejects out-of-range values, `NaN`, `inf`, comments, semicolons, braces, and `url(`.
pub(super) fn safe_rgba_css(raw: &str, fallback: &'static str) -> String {
    let Some(inner) = raw.strip_prefix("rgba(").and_then(|s| s.strip_suffix(')')) else {
        return fallback.to_string();
    };
    let valid_chars = inner
        .bytes()
        .all(|b| b.is_ascii_digit() || matches!(b, b',' | b'.' | b' '));
    let mut parts = inner.split(',');
    let parts_ok = if let (Some(r), Some(g), Some(b), Some(a), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) {
        // Parse as `f64` so values slightly above 1.0 or 255.0 cannot round down into range.
        let rgb_ok = [r, g, b].into_iter().all(|part| {
            let trimmed = part.trim();
            !trimmed.is_empty()
                && trimmed
                    .parse::<f64>()
                    .is_ok_and(|v| v.is_finite() && (0.0..=255.0).contains(&v))
        });
        let alpha_trimmed = a.trim();
        let alpha_ok = !alpha_trimmed.is_empty()
            && alpha_trimmed
                .parse::<f64>()
                .is_ok_and(|v| v.is_finite() && (0.0..=1.0).contains(&v));
        rgb_ok && alpha_ok
    } else {
        false
    };
    if valid_chars && parts_ok {
        raw.to_string()
    } else {
        fallback.to_string()
    }
}

/// Return a copy of `theme` with all float and geometry fields guaranteed finite and bounded so
/// downstream `generate_shell_gtk4_css` and `flatten_niridesk_css` cannot emit `NaN`/`inf`.
pub(super) fn sanitize_theme(theme: &ResolvedTheme) -> ResolvedTheme {
    let mut clean = theme.clone();
    clean.base_size_px = clamp_finite(clean.base_size_px, 14.0, 10.0, 24.0);
    clean.mono_size_pt = clamp_finite(clean.mono_size_pt, 10.5, 8.0, 20.0);
    clean.font_scale = clamp_finite(clean.font_scale, 1.0, MIN_FONT_SCALE, MAX_FONT_SCALE);
    clean.overline_tracking_px = clamp_finite(clean.overline_tracking_px, 0.8, 0.0, 4.0);
    clean.opacity_override = clean
        .opacity_override
        .filter(|v| v.is_finite())
        .map(|v| v.clamp(MIN_OPACITY_OVERRIDE, MAX_OPACITY_OVERRIDE));

    let e = &mut clean.elevation;
    e.rail_opacity = clamp_finite(e.rail_opacity, 0.86, 0.0, 1.0);
    e.deck_opacity = clamp_finite(e.deck_opacity, 0.90, 0.0, 1.0);
    e.studio_opacity = clamp_finite(e.studio_opacity, 0.92, 0.0, 1.0);
    e.osd_opacity = clamp_finite(e.osd_opacity, 0.92, 0.0, 1.0);
    e.terminal_opacity = clamp_finite(e.terminal_opacity, 0.90, 0.0, 1.0);
    e.shadow_alpha = clamp_finite(e.shadow_alpha, 0.36, 0.0, 1.0);
    e.hairline_alpha = clamp_finite(e.hairline_alpha, 0.12, 0.0, 1.0);
    e.hairline_strong_alpha = clamp_finite(e.hairline_strong_alpha, 0.22, 0.0, 1.0);
    e.shadow_offset_y_px = e.shadow_offset_y_px.clamp(-32, 32);
    e.shadow_blur_px = e.shadow_blur_px.min(64);
    e.shadow_spread_px = e.shadow_spread_px.min(16);

    let g = &mut clean.geometry;
    g.border_width_px = g.border_width_px.clamp(1, 4);
    g.accent_spine_px = g.accent_spine_px.min(8);
    g.island_radius_px = g.island_radius_px.clamp(4, 20);
    g.card_radius_px = g.card_radius_px.clamp(4, 14);
    g.control_radius_px = g.control_radius_px.clamp(2, 10);
    g.rail_width_px = g.rail_width_px.clamp(24, 96);
    g.rail_radius_px = g.rail_radius_px.min(32);
    g.window_radius_px = g.window_radius_px.min(32);
    g.deck_radius_px = g.deck_radius_px.min(32);
    g.pill_radius_px = g.pill_radius_px.min(999);
    g.badge_radius_px = g.badge_radius_px.min(16);
    g.layout_gap_px = g.layout_gap_px.clamp(4, 32);

    clean
}

/// Build polarity-aware optical metrics from a sanitized [`ResolvedTheme`].
fn compute_metrics(theme: &ResolvedTheme) -> CaptureCssMetrics {
    let r = &theme.roles;
    let g = &theme.geometry;
    let e = &theme.elevation;
    let dark = theme.mode.is_dark();

    // When compositor blur is disabled, lift glass surface floor slightly so floating controls
    // stay effortlessly legible over busy desktop screenshots.
    let blur_floor_lift = if e.niri_blur_enabled { 0.0 } else { 0.06 };
    let safe_deck = clamp_finite(e.deck_opacity, if dark { 0.90 } else { 0.92 }, 0.0, 1.0);
    let safe_osd = clamp_finite(e.osd_opacity, 0.92, 0.0, 1.0);
    let safe_shadow = clamp_finite(e.shadow_alpha, 0.36, 0.0, 1.0);

    let toolbar_alpha = clamp_finite(safe_deck + blur_floor_lift, 0.90, 0.76, 0.97);
    let toast_alpha = clamp_finite(safe_osd + blur_floor_lift, 0.92, 0.82, 0.98);
    let pill_alpha = clamp_finite(safe_osd - 0.04 + blur_floor_lift, 0.88, 0.74, 0.96);

    let fallback_bg = if dark {
        "rgba(20, 24, 30, 0.92)"
    } else {
        "rgba(244, 246, 250, 0.94)"
    };
    let toolbar_bg = safe_rgba_css(&r.surface_card.to_rgba_css(toolbar_alpha), fallback_bg);
    let toast_bg = safe_rgba_css(&r.surface_highest.to_rgba_css(toast_alpha), fallback_bg);
    let pill_bg = safe_rgba_css(&r.surface_high.to_rgba_css(pill_alpha), fallback_bg);

    let border_w = g.border_width_px.clamp(1, 4);
    let toolbar_radius = g.island_radius_px.clamp(4, 20);
    let card_radius = g.card_radius_px.clamp(4, 14);
    let ctrl_radius = g.control_radius_px.clamp(2, 10);

    let accent_hex = safe_hex_color(&r.accent.to_hex(), "#38bdf8");
    let on_accent_hex = safe_hex_color(&r.on_accent.to_hex(), "#051316");
    let ink_hex = safe_hex_color(&r.ink.to_hex(), if dark { "#f4f6fa" } else { "#0f1720" });
    let muted_hex = safe_hex_color(
        &r.ink_muted.to_hex(),
        if dark { "#9aa5b5" } else { "#4b5563" },
    );
    let success_hex = safe_hex_color(&r.success.to_hex(), "#22c55e");
    let on_success_hex = safe_hex_color(&r.on_success.to_hex(), "#051316");
    let on_error_hex = safe_hex_color(&r.on_error.to_hex(), "#ffffff");

    let glass_sheen = if dark {
        "linear-gradient(180deg, rgba(255, 255, 255, 0.075) 0%, rgba(255, 255, 255, 0.015) 38%, rgba(0, 0, 0, 0.05) 100%)"
    } else {
        "linear-gradient(180deg, rgba(255, 255, 255, 0.56) 0%, rgba(255, 255, 255, 0.14) 44%, rgba(15, 23, 32, 0.03) 100%)"
    };
    let drop_alpha = if dark {
        clamp_finite(safe_shadow, 0.36, 0.28, 0.52)
    } else {
        clamp_finite(safe_shadow * 0.42, 0.14, 0.10, 0.20)
    };
    let drop_shadow = safe_rgba_css(&Rgb::BLACK.to_rgba_css(drop_alpha), "rgba(0, 0, 0, 0.360)");
    let toolbar_shadow = if dark {
        format!(
            "0 12px 32px {drop_shadow}, inset 0 1px 0 rgba(255, 255, 255, 0.14), inset 0 -1px 0 rgba(0, 0, 0, 0.28)"
        )
    } else {
        format!(
            "0 10px 28px {drop_shadow}, inset 0 1px 0 rgba(255, 255, 255, 0.84), inset 0 -1px 0 rgba(15, 23, 32, 0.08)"
        )
    };
    let card_shadow = if dark {
        format!(
            "0 8px 24px {drop_shadow}, inset 0 1px 0 rgba(255, 255, 255, 0.14), inset 0 -1px 0 rgba(0, 0, 0, 0.26)"
        )
    } else {
        format!(
            "0 8px 22px {drop_shadow}, inset 0 1px 0 rgba(255, 255, 255, 0.82), inset 0 -1px 0 rgba(15, 23, 32, 0.07)"
        )
    };
    let ctrl_rim = if dark {
        "0 1px 2px rgba(0, 0, 0, 0.18), inset 0 1px 0 rgba(255, 255, 255, 0.08)"
    } else {
        "0 1px 2px rgba(15, 23, 32, 0.05), inset 0 1px 0 rgba(255, 255, 255, 0.72)"
    };
    // Matches `niridesk-design`'s `guard_semantic` danger tint (18% dark / 10% light) so
    // `--nd-danger` foreground ink preserves >= 4.5:1 contrast over the red hover wash.
    let danger_hover_pct = if dark { 20 } else { 12 };
    let spine_w = g.accent_spine_px.min(8);
    let spine_rule = if spine_w > 0 {
        format!("border-left: {spine_w}px solid var(--nd-accent);")
    } else {
        String::new()
    };
    let motion_fast = if theme.reduced_motion {
        "transition: none;"
    } else {
        "transition: background-color 140ms ease, border-color 140ms ease, color 140ms ease, box-shadow 160ms cubic-bezier(0.22, 1, 0.36, 1);"
    };
    let safe_base_px = clamp_finite(theme.base_size_px, 14.0, 10.0, 24.0);
    let meta_px = clamp_finite(safe_base_px * 0.78, 11.0, 10.0, 15.0).round();

    CaptureCssMetrics {
        toolbar_bg,
        toast_bg,
        pill_bg,
        border_w,
        toolbar_radius,
        card_radius,
        ctrl_radius,
        accent_hex,
        on_accent_hex,
        ink_hex,
        muted_hex,
        success_hex,
        on_success_hex,
        on_error_hex,
        glass_sheen,
        toolbar_shadow,
        card_shadow,
        ctrl_rim,
        danger_hover_pct,
        spine_rule,
        motion_fast,
        meta_px,
    }
}

/// Generate warning-free GTK 4.12 flattened Spatial Glass v2 CSS for `niridesk-capture`.
pub(super) fn build_gtk4_css(theme: &ResolvedTheme) -> String {
    let clean_theme = sanitize_theme(theme);
    let base_css = generate_shell_gtk4_css(&clean_theme);
    let metrics = compute_metrics(&clean_theme);
    let capture_extra = css_templates::render_capture_css(&metrics);
    format!(
        "{base_css}\n{}",
        niridesk_design::flatten_niridesk_css(&capture_extra, &clean_theme)
    )
}
