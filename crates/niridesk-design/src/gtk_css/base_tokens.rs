//! Design-token CSS custom property exporter (`niridesk_css_tokens`) and shared
//! single-pass Rust `format!`-compatible template renderer for `gtk_css::*` sections.

use crate::contrast::Rgb;
use crate::css_flatten::flatten_niridesk_css;
use crate::tokens::{ResolvedTheme, is_bidi_format_char, is_safe_token_name};

use super::{compute_interactive_polarity_colors, drawers_css, rail_css, rail_pods_css};

/// Return `value` unchanged when finite, or `fallback` to prevent `NaN`/`inf` from leaking into CSS.
#[inline]
fn finite_px(value: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value
    } else {
        fallback
    }
}

/// Strip control chars, canonical Bidi format chars, U+2028/U+2029, non-ASCII Unicode whitespace,
/// and `*`/`/` so untrusted or deserialized `preset_id` values can never break out of CSS comments.
pub(super) fn sanitize_css_comment_token(raw: &str) -> String {
    raw.chars()
        .filter(|&c| {
            !c.is_control()
                && !is_bidi_format_char(c)
                && !matches!(c, '\u{2028}' | '\u{2029}')
                && !(!c.is_ascii() && c.is_whitespace())
                && c != '*'
                && c != '/'
        })
        .collect()
}

/// Return a validated CSS font-family token or `fallback` when a deserialized `ResolvedTheme`
/// carries metacharacters, comment breakouts, control bytes, or Bidi format chars.
fn sanitize_css_font_token<'a>(raw: &'a str, fallback: &'static str) -> &'a str {
    let trimmed = raw.trim();
    if is_safe_token_name(trimmed) {
        trimmed
    } else {
        fallback
    }
}


/// Build the complete semantic CSS token substitution table for `theme`, shared across
/// `niridesk-design`, `niridesk-studio`, and `niridesk-capture` during GTK 4.12 static flattening.
pub fn niridesk_css_tokens(theme: &ResolvedTheme) -> Vec<(&'static str, String)> {
    let r = &theme.roles;
    let e = &theme.elevation;
    let island_bg = r.surface_card.to_rgba_css(e.rail_opacity);
    let border_subtle = if theme.mode.is_dark() {
        "rgba(255, 255, 255, 0.09)"
    } else {
        "rgba(15, 23, 32, 0.11)"
    };
    let border_strong = if theme.mode.is_dark() {
        "rgba(255, 255, 255, 0.16)"
    } else {
        "rgba(15, 23, 32, 0.20)"
    };
    let specular_top = if theme.mode.is_dark() {
        "rgba(255, 255, 255, 0.14)"
    } else {
        "rgba(255, 255, 255, 0.86)"
    };
    let specular_bottom = if theme.mode.is_dark() {
        "rgba(0, 0, 0, 0.26)"
    } else {
        "rgba(15, 23, 32, 0.08)"
    };
    let glass_hover = if theme.mode.is_dark() {
        "rgba(255, 255, 255, 0.09)"
    } else {
        "rgba(15, 23, 32, 0.06)"
    };
    let glass_press = if theme.mode.is_dark() {
        "rgba(255, 255, 255, 0.14)"
    } else {
        "rgba(15, 23, 32, 0.11)"
    };
    let (error_hover, accent_active) = compute_interactive_polarity_colors(theme);
    let dark = theme.mode.is_dark();
    let warn_soft = format!(
        "rgba({}, {}, {}, {})",
        r.warning.r,
        r.warning.g,
        r.warning.b,
        if dark { "0.16" } else { "0.14" }
    );
    let err_soft = format!(
        "rgba({}, {}, {}, {})",
        r.error.r,
        r.error.g,
        r.error.b,
        if dark { "0.20" } else { "0.16" }
    );

    vec![
        ("--nd-sunken", r.surface_sunken.to_hex()),
        ("--nd-bg", r.background.to_hex()),
        ("--nd-surface-low", r.surface_low.to_hex()),
        ("--nd-surface-card", r.surface_card.to_hex()),
        ("--nd-surface-high", r.surface_high.to_hex()),
        ("--nd-surface-highest", r.surface_highest.to_hex()),
        ("--nd-ink", r.ink.to_hex()),
        ("--nd-ink-secondary", r.ink_secondary.to_hex()),
        ("--nd-ink-muted", r.ink_muted.to_hex()),
        ("--nd-accent", r.accent.to_hex()),
        ("--nd-accent-hover", r.accent_hover.to_hex()),
        ("--nd-accent-active", accent_active.to_hex()),
        ("--nd-on-accent", r.on_accent.to_hex()),
        ("--nd-accent-container", r.accent_container.to_hex()),
        ("--nd-on-accent-container", r.on_accent_container.to_hex()),
        ("--nd-secondary", r.secondary.to_hex()),
        ("--nd-on-secondary", r.on_secondary.to_hex()),
        ("--nd-secondary-container", r.secondary_container.to_hex()),
        (
            "--nd-on-secondary-container",
            r.on_secondary_container.to_hex(),
        ),
        ("--nd-success", r.success.to_hex()),
        ("--nd-on-success", r.on_success.to_hex()),
        ("--nd-warning", r.warning.to_hex()),
        ("--nd-warning-soft", warn_soft),
        ("--nd-on-warning", r.on_warning.to_hex()),
        ("--nd-error", r.error.to_hex()),
        ("--nd-error-soft", err_soft),
        ("--nd-danger", r.error.to_hex()),
        ("--nd-error-hover", error_hover.to_hex()),
        ("--nd-on-error", r.on_error.to_hex()),
        ("--nd-hairline", r.hairline.to_hex()),
        ("--nd-hairline-strong", r.hairline_strong.to_hex()),
        ("--nd-border-subtle", border_subtle.to_string()),
        ("--nd-border-strong", border_strong.to_string()),
        ("--nd-specular-top", specular_top.to_string()),
        ("--nd-specular-bottom", specular_bottom.to_string()),
        ("--nd-glass-hover", glass_hover.to_string()),
        ("--nd-glass-press", glass_press.to_string()),
        ("--nd-island-bg", island_bg),
    ]
}

/// Generate valid, warning-free GTK 4.12 static flattened CSS for the native NiriDesk Shell &
/// Studio surfaces (`Spatial Rail`, `Quick Control Deck`, `10-Domain Studio`, `Omni-Ray`, `AI Drawer`,
/// `Notification Center`, `OSD`, `Lock`, `Power`).
///
/// Flattens all semantic tokens and premultiplied OKLab mixes into concrete `#RRGGBB`/`rgba(...)`
/// values compatible with GTK `>= 4.12` (Ubuntu 24.04 / Debian 13 / Fedora / Arch), keeping Pango
/// OpenType tabular numerals (`"tnum"`), 0 `var(--*)`, 0 `color-mix()`, and 0 Web-only properties.
pub fn generate_shell_gtk4_css(theme: &ResolvedTheme) -> String {
    let r = &theme.roles;
    let g = &theme.geometry;
    let e = &theme.elevation;

    let rail_bg = r.surface_low.to_rgba_css(e.rail_opacity);
    let island_bg = r.surface_card.to_rgba_css(e.rail_opacity);
    let deck_bg = r.surface_card.to_rgba_css(e.deck_opacity);
    let studio_bg = r.background.to_rgba_css(e.studio_opacity);
    let osd_opacity = if e.osd_opacity.is_finite() {
        e.osd_opacity
    } else {
        0.0
    };
    let osd_bg = r.surface_highest.to_rgba_css(osd_opacity);
    let popover_bg = r.surface_highest.to_rgba_css(osd_opacity.max(0.92));
    let shadow_alpha_raw = if e.shadow_alpha.is_finite() {
        e.shadow_alpha
    } else {
        0.0
    };
    let shadow_alpha = if theme.mode.is_dark() {
        shadow_alpha_raw
    } else {
        (shadow_alpha_raw * 0.44).clamp(0.10, 0.20)
    };
    let shadow_color = Rgb::BLACK.to_rgba_css(shadow_alpha);
    let scrim_bg = if theme.mode.is_dark() {
        "rgba(4, 7, 11, 0.62)"
    } else {
        "rgba(15, 23, 32, 0.34)"
    };
    let warn_tint = if theme.mode.is_dark() { 16 } else { 10 };

    let glass_sheen = if theme.mode.is_dark() {
        "linear-gradient(180deg, rgba(255, 255, 255, 0.075) 0%, rgba(255, 255, 255, 0.015) 38%, rgba(0, 0, 0, 0.05) 100%)"
    } else {
        "linear-gradient(180deg, rgba(255, 255, 255, 0.56) 0%, rgba(255, 255, 255, 0.14) 44%, rgba(15, 23, 32, 0.03) 100%)"
    };

    let floating_rim = if theme.mode.is_dark() {
        "inset 0 1px 0 rgba(255, 255, 255, 0.13), inset 0 -1px 0 rgba(0, 0, 0, 0.28)"
    } else {
        "inset 0 1px 0 rgba(255, 255, 255, 0.84), inset 0 -1px 0 rgba(15, 23, 32, 0.07)"
    };
    let island_rim = if theme.mode.is_dark() {
        "inset 0 1px 0 rgba(255, 255, 255, 0.15), inset 0 -1px 0 rgba(0, 0, 0, 0.30)"
    } else {
        "inset 0 1px 0 rgba(255, 255, 255, 0.88), inset 0 -1px 0 rgba(15, 23, 32, 0.08)"
    };
    let specular_card = if theme.mode.is_dark() {
        "0 2px 6px rgba(0, 0, 0, 0.22), inset 0 1px 0 rgba(255, 255, 255, 0.08)"
    } else {
        "0 2px 6px rgba(15, 23, 32, 0.06), inset 0 1px 0 rgba(255, 255, 255, 0.78)"
    };
    let specular_ctrl = if theme.mode.is_dark() {
        "0 1px 2px rgba(0, 0, 0, 0.18), inset 0 1px 0 rgba(255, 255, 255, 0.06)"
    } else {
        "0 1px 2px rgba(15, 23, 32, 0.05), inset 0 1px 0 rgba(255, 255, 255, 0.72)"
    };
    let popover_shadow = if theme.mode.is_dark() {
        "0 12px 32px rgba(0, 0, 0, 0.44), inset 0 1px 0 rgba(255, 255, 255, 0.12)"
    } else {
        "0 10px 28px rgba(15, 23, 32, 0.16), inset 0 1px 0 rgba(255, 255, 255, 0.84)"
    };
    let tooltip_shadow = if theme.mode.is_dark() {
        "0 6px 18px rgba(0, 0, 0, 0.42), inset 0 1px 0 rgba(255, 255, 255, 0.10)"
    } else {
        "0 6px 16px rgba(15, 23, 32, 0.14), inset 0 1px 0 rgba(255, 255, 255, 0.80)"
    };

    let island_r = g.island_radius_px;
    let island_inner_r = island_r
        .saturating_sub(4)
        .max(g.control_radius_px.min(island_r))
        .max(3);
    let tooltip_r = g.control_radius_px.max(6);

    let spine_rule = if g.accent_spine_px > 0 {
        format!("border-left: {}px solid var(--nd-accent);", g.accent_spine_px)
    } else {
        String::new()
    };
    let h_spine_rule = if g.accent_spine_px > 0 {
        format!(
            "border-bottom: {}px solid var(--nd-accent);",
            g.accent_spine_px.min(2)
        )
    } else {
        String::new()
    };
    let tnum_rule = if theme.tabular_numerals {
        "font-feature-settings: \"tnum\" 1;"
    } else {
        "font-feature-settings: normal;"
    };
    let motion_fast = if theme.reduced_motion {
        "transition: none;"
    } else {
        "transition: background-color 140ms ease, border-color 140ms ease, color 140ms ease, box-shadow 160ms cubic-bezier(0.22, 1, 0.36, 1), transform 130ms cubic-bezier(0.22, 1, 0.36, 1), opacity 140ms ease;"
    };
    let record_pulse_anim = if theme.reduced_motion {
        "animation: none;"
    } else {
        "animation: nd-record-pulse 1800ms ease-in-out infinite;"
    };
    let press_transform = if theme.reduced_motion {
        ""
    } else {
        "transform: scale(0.96);"
    };

    let base_size_px = finite_px(theme.base_size_px, 14.0);
    let headline_px = finite_px((base_size_px * 1.48).round(), 21.0).to_string();
    let title_px = finite_px((base_size_px * 1.11).round(), 16.0).to_string();
    let caption_px = finite_px((base_size_px * 0.88).max(11.5).round(), 12.0).to_string();
    let overline_px = finite_px((base_size_px * 0.81).max(10.5).round(), 11.0).to_string();
    let telem_sub_px = finite_px((base_size_px * 0.72).max(10.0).round(), 10.0).to_string();
    let telem_num_px = finite_px((base_size_px * 0.86).max(12.0).round(), 12.0).to_string();
    let telem_val_px = finite_px((base_size_px * 0.74).max(10.0).round(), 10.0).to_string();
    let tracking_px = finite_px(theme.overline_tracking_px, 0.0);

    let (warn_s, base_s, body_w, border_w, rail_r, rail_w, ctrl_r) = (
        warn_tint.to_string(),
        base_size_px.to_string(),
        theme.body_weight.to_string(),
        g.border_width_px.to_string(),
        g.rail_radius_px.to_string(),
        g.rail_width_px.to_string(),
        g.control_radius_px.to_string(),
    );
    let (tooltip_rs, island_rs, island_inner_rs, deck_rs, sh_y, sh_blur, sh_spread) = (
        tooltip_r.to_string(),
        island_r.to_string(),
        island_inner_r.to_string(),
        g.deck_radius_px.to_string(),
        e.shadow_offset_y_px.to_string(),
        e.shadow_blur_px.to_string(),
        e.shadow_spread_px.to_string(),
    );
    let (gap, card_r, headline_w, tracking, pill_r, win_r, badge_r) = (
        g.layout_gap_px.to_string(),
        g.card_radius_px.to_string(),
        theme.headline_weight.min(600).to_string(),
        tracking_px.to_string(),
        g.pill_radius_px.to_string(),
        g.window_radius_px.to_string(),
        g.badge_radius_px.to_string(),
    );

    let safe_preset = sanitize_css_comment_token(&theme.preset_id);
    let safe_sans = sanitize_css_font_token(&theme.ui_sans_family, "sans-serif");
    let safe_cjk = sanitize_css_font_token(&theme.cjk_fallback_family, "sans-serif");
    let safe_display = sanitize_css_font_token(&theme.display_family, "sans-serif");
    let safe_mono = sanitize_css_font_token(&theme.mono_family, "monospace");

    let vars: [(&str, &str); 49] = [
        ("preset", &safe_preset), ("mode", theme.mode.as_str()), ("eye_care", theme.eye_care.as_str()),
        ("glass_sheen", glass_sheen), ("floating_rim", floating_rim), ("island_rim", island_rim),
        ("specular_card", specular_card), ("specular_ctrl", specular_ctrl), ("popover_bg", &popover_bg),
        ("popover_shadow", popover_shadow), ("tooltip_shadow", tooltip_shadow), ("tooltip_r", &tooltip_rs),
        ("island_bg", &island_bg), ("island_r", &island_rs), ("island_inner_r", &island_inner_rs),
        ("record_pulse_anim", record_pulse_anim), ("press_transform", press_transform), ("scrim_bg", scrim_bg),
        ("warn_tint", &warn_s), ("sans", safe_sans), ("cjk", safe_cjk),
        ("display", safe_display), ("mono", safe_mono), ("base_px", &base_s),
        ("body_weight", &body_w), ("tnum_rule", tnum_rule), ("rail_bg", &rail_bg),
        ("border_w", &border_w), ("rail_r", &rail_r), ("rail_w", &rail_w), ("ctrl_r", &ctrl_r),
        ("motion_fast", motion_fast), ("spine_rule", &spine_rule), ("h_spine_rule", &h_spine_rule),
        ("deck_bg", &deck_bg), ("deck_r", &deck_rs), ("sh_y", &sh_y), ("sh_blur", &sh_blur),
        ("sh_spread", &sh_spread), ("shadow_color", &shadow_color), ("gap", &gap), ("card_r", &card_r),
        ("studio_bg", &studio_bg), ("headline_px", &headline_px), ("headline_weight", &headline_w),
        ("title_px", &title_px), ("overline_px", &overline_px), ("tracking", &tracking),
        ("caption_px", &caption_px),
    ];
    let vars_extra: [(&str, &str); 7] = [
        ("telem_sub_px", &telem_sub_px), ("telem_num_px", &telem_num_px), ("telem_val_px", &telem_val_px),
        ("pill_r", &pill_r), ("osd_bg", &osd_bg), ("win_r", &win_r), ("badge_r", &badge_r),
    ];
    let mut all_vars = Vec::with_capacity(vars.len() + vars_extra.len());
    all_vars.extend_from_slice(&vars);
    all_vars.extend_from_slice(&vars_extra);

    let mut raw = String::with_capacity(64 * 1024);
    raw.push_str(&render_css_template(rail_css::SHELL_BASE_AND_RAIL_CSS, &all_vars));
    raw.push_str(&render_css_template(drawers_css::DRAWERS_AND_STOCK_CSS, &all_vars));
    raw.push_str(&render_css_template(rail_pods_css::RAIL_PODS_AND_TELEM_CSS, &all_vars));
    raw.push_str(rail_css::SCROLL_EDGE_CSS);
    flatten_niridesk_css(&raw, theme)
}

/// Single-pass template expander matching Rust `format!` semantics for `{{`, `}}`, and `{key}`.
/// Avoids any double-substitution while preserving byte-for-byte identical CSS output.
pub(super) fn render_css_template(tpl: &str, vars: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(tpl.len() + 2048);
    let bytes = tpl.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'{' if i + 1 < bytes.len() && bytes[i + 1] == b'{' => {
                out.push('{');
                i += 2;
            }
            b'}' if i + 1 < bytes.len() && bytes[i + 1] == b'}' => {
                out.push('}');
                i += 2;
            }
            b'{' => {
                if let Some(rel_end) = tpl[i + 1..].find('}') {
                    let key = &tpl[i + 1..i + 1 + rel_end];
                    if let Some((_, val)) = vars.iter().find(|(k, _)| *k == key) {
                        out.push_str(val);
                    } else {
                        out.push('{');
                        out.push_str(key);
                        out.push('}');
                    }
                    i += rel_end + 2;
                } else {
                    out.push('{');
                    i += 1;
                }
            }
            _ => {
                let ch = tpl[i..].chars().next().unwrap_or('\0');
                out.push(ch);
                i += ch.len_utf8();
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::presets::default_preset;
    use crate::tokens::{ColorMode, EyeCareMode};

    fn assert_no_non_finite_css(css: &str, label: &str) {
        let lower = css.to_ascii_lowercase();
        for forbidden in [
            "nanpx", "infpx", "nan;", "inf;", "(nan", "(inf", ", nan", ", inf", " nan,", " inf,",
            ": nan", ": inf",
        ] {
            assert!(
                !lower.contains(forbidden),
                "{label}: leaked non-finite CSS token '{forbidden}'"
            );
        }
    }

    #[test]
    fn generate_shell_gtk4_css_guards_non_finite_theme_floats() {
        for mode in [ColorMode::Dark, ColorMode::Light] {
            for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                let mut theme = default_preset().resolve(mode, EyeCareMode::Standard, false);
                theme.base_size_px = bad;
                theme.overline_tracking_px = bad;
                theme.elevation.rail_opacity = bad;
                theme.elevation.deck_opacity = bad;
                theme.elevation.studio_opacity = bad;
                theme.elevation.osd_opacity = bad;
                theme.elevation.shadow_alpha = bad;
                let css = generate_shell_gtk4_css(&theme);
                assert_no_non_finite_css(&css, "generate_shell_gtk4_css");
                assert!(css.contains("font-size: 14px;"), "expected 14px fallback in {mode:?}");
                for (_, val) in niridesk_css_tokens(&theme) {
                    assert_no_non_finite_css(&val, "niridesk_css_tokens");
                }
            }
        }
    }

    #[test]
    fn generate_shell_gtk4_css_guards_scaled_overflow_from_f32_max() {
        let mut theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Standard, false);
        theme.base_size_px = f32::MAX;
        let css = generate_shell_gtk4_css(&theme);
        assert_no_non_finite_css(&css, "f32::MAX scaled typography");
    }

    #[test]
    fn gtk_css_sanitizes_comment_breakouts_and_untrusted_font_tokens() {
        use crate::gtk_css::{GtkVersion, generate_app_gtk_css, generate_clean_gtk3_user_css};

        let mut theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Standard, false);
        theme.preset_id = "bad */ body { color: red; } /*\n\u{202E}".to_string();
        theme.ui_sans_family = "Inter\" ; background: red; /*".to_string();
        theme.cjk_fallback_family = "CJK\u{202E}Font".to_string();
        theme.display_family = "Disp//Font".to_string();
        theme.mono_family = "Mono}".to_string();

        let shell_css = generate_shell_gtk4_css(&theme);
        let first_line = shell_css.lines().next().unwrap_or("");
        assert_eq!(first_line.matches("*/").count(), 1);
        assert!(!first_line.contains('\u{202E}'));
        assert!(!shell_css.contains("background: red"));
        assert!(!shell_css.contains("Disp//Font"));
        assert!(!shell_css.contains("Mono}"));
        assert!(shell_css.contains("font-family: \"sans-serif\", \"sans-serif\", sans-serif;"));
        assert!(shell_css.contains("font-family: \"monospace\", \"sans-serif\", monospace;"));

        for css in [
            generate_app_gtk_css(&theme, GtkVersion::Gtk4),
            generate_app_gtk_css(&theme, GtkVersion::Gtk3),
            generate_clean_gtk3_user_css(&theme),
        ] {
            let hdr = css.lines().next().unwrap_or("");
            assert_eq!(hdr.matches("*/").count(), 1);
            assert!(!hdr.contains('\u{202E}'));
        }
    }
}
