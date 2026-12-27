//! Unit tests for opacity override normalization and font/icon token injection guards.
//!
//! - **Owns**: Offline pure-logic tests for `tokens::{schema, resolver}`.

use super::*;
use crate::{UiLocale, default_preset};

#[test]
fn resolve_opacity_override_handles_legacy_defaults_and_explicit_flags() {
    // Legacy files (missing `custom_opacity`) with historical defaults must NOT override glass.
    assert_eq!(resolve_opacity_override(1.0, None), None);
    assert_eq!(resolve_opacity_override(0.998, None), None);
    assert_eq!(resolve_opacity_override(0.95, None), None);
    assert_eq!(resolve_opacity_override(0.952, None), None);
    // Genuine legacy custom values and invalid/NaN values.
    assert_eq!(resolve_opacity_override(0.82, None), Some(0.82));
    assert_eq!(resolve_opacity_override(9.9, None), None);
    assert_eq!(resolve_opacity_override(0.2, None), None);
    assert_eq!(resolve_opacity_override(f32::NAN, None), None);
    // Explicit `custom_opacity: false` always yields preset-native glass.
    assert_eq!(resolve_opacity_override(1.0, Some(false)), None);
    assert_eq!(resolve_opacity_override(0.82, Some(false)), None);
    // Explicit `custom_opacity: true` honors the value and clamps bounds.
    assert_eq!(resolve_opacity_override(1.0, Some(true)), Some(1.0));
    assert_eq!(resolve_opacity_override(0.95, Some(true)), Some(0.95));
    assert_eq!(resolve_opacity_override(0.82, Some(true)), Some(0.82));
    assert_eq!(
        resolve_opacity_override(9.9, Some(true)),
        Some(MAX_OPACITY_OVERRIDE)
    );
    assert_eq!(
        resolve_opacity_override(0.1, Some(true)),
        Some(MIN_OPACITY_OVERRIDE)
    );
    assert_eq!(resolve_opacity_override(f32::NAN, Some(true)), None);
}

#[test]
fn font_and_icon_overrides_reject_injection_and_preserve_cjk_names() {
    let base = default_preset().resolve(ColorMode::Dark, EyeCareMode::Standard, false);
    let safe = base
        .clone()
        .with_icon_theme(Some("Papirus-Dark".to_string()))
        .with_font_overrides(
            Some("更纱黑体 SC, Inter"),
            Some("JetBrains Mono"),
            Some(12.5),
        );
    assert_eq!(safe.effective_icon_theme(), "Papirus-Dark");
    assert_eq!(safe.ui_sans_family, "更纱黑体 SC, Inter");
    assert_eq!(safe.mono_family, "JetBrains Mono");
    assert_eq!(safe.mono_size_pt, 12.5);

    // Injection payloads with CSS/KDL/control chars are ignored safely.
    let bad = base
        .clone()
        .with_icon_theme(Some("Bad; } color: red".to_string()))
        .with_font_overrides(
            Some("Inter\" ; font-size: 99px"),
            Some("Mono\nEvil"),
            Some(f32::NAN),
        );
    assert_eq!(bad.effective_icon_theme(), "Papirus-Dark");
    assert_eq!(bad.ui_sans_family, base.ui_sans_family);
    assert_eq!(bad.mono_family, base.mono_family);
    assert_eq!(bad.mono_size_pt, base.mono_size_pt);
}

#[test]
fn token_name_blocks_comments_and_bidi_and_font_scale_guards_non_finite() {
    for bad in [
        "Font/*comment",
        "Font*/comment",
        "Font//comment",
        "Font\u{061C}",
        "Font\u{200B}",
        "Font\u{202A}",
        "Font\u{202E}",
        "Font\u{2060}",
        "Font\u{2066}",
        "Font\u{2069}",
        "Font\u{FEFF}",
    ] {
        assert!(!is_safe_token_name(bad), "expected rejection for {bad:?}");
    }

    let mut theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Standard, false);
    theme.font_scale = f32::NAN;
    let updated = theme.with_font_overrides(None, None, Some(12.0));
    assert!(updated.mono_size_pt.is_finite());
    assert_eq!(updated.mono_size_pt, 12.0);
}

#[test]
fn canonical_17_bidi_and_css_metacharacters_are_blocked_in_tokens() {
    const CANONICAL_17_BIDI: [char; 17] = [
        '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
        '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
        '\u{2068}', '\u{2069}', '\u{FEFF}',
    ];

    for ch in CANONICAL_17_BIDI {
        assert!(is_bidi_format_char(ch), "missing Bidi guard for U+{:04X}", ch as u32);
        let payload = format!("Inter{ch}Regular");
        assert!(!is_safe_token_name(&payload), "token accepted Bidi U+{:04X}", ch as u32);
    }

    for bad in [
        "Inter\n} body { color: red; }",
        "Inter\r\nfont-size: 99px",
        "Inter; color: red",
        "Inter } .evil { }",
        "Inter { color: red }",
        "Inter /* breakout */",
        "Inter */ breakout",
        "Inter // comment",
        "Inter\0Null",
        "Inter\"Quote",
        "Inter'Single",
        "Inter\\Slash",
        "",
    ] {
        assert!(!is_safe_token_name(bad), "expected rejection for {bad:?}");
    }
    assert!(!is_safe_token_name(&"a".repeat(129)));
    assert!(is_safe_token_name("Noto Sans CJK SC, Inter"));
}

#[test]
fn is_bidi_format_char_matches_exact_canonical_17_set_and_rejects_safe_ranges() {
    const CANONICAL_17_BIDI: [char; 17] = [
        '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
        '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
        '\u{2068}', '\u{2069}', '\u{FEFF}',
    ];

    // Exact match: every canonical code point returns true and nothing else in Unicode does.
    let matched: Vec<char> = ('\0'..=char::MAX)
        .filter(|&c| is_bidi_format_char(c))
        .collect();
    assert_eq!(matched.as_slice(), CANONICAL_17_BIDI.as_slice());

    // Explicit non-match checks for printable ASCII.
    for ch in (0x20u8..=0x7Eu8).map(char::from) {
        assert!(
            !is_bidi_format_char(ch),
            "safe ASCII char U+{:04X} falsely flagged as Bidi/format",
            ch as u32
        );
    }

    // Explicit non-match checks for C0, DEL, and C1 control characters (handled by is_control()).
    for ch in (0x00u8..=0x1Fu8)
        .map(char::from)
        .chain(std::iter::once('\x7F'))
        .chain((0x80u8..=0x9Fu8).map(char::from))
    {
        assert!(
            !is_bidi_format_char(ch),
            "control char U+{:04X} falsely flagged as Bidi/format",
            ch as u32
        );
    }

    // Explicit non-match checks for adjacent range boundaries, CJK/Kana/Hangul, and emoji.
    for ch in [
        // Range boundary neighbors.
        '\u{061B}', '\u{061D}', '\u{200A}', '\u{2010}', '\u{2029}', '\u{202F}', '\u{205F}',
        '\u{2061}', '\u{2065}', '\u{206A}', '\u{FEFE}', '\u{FF00}',
        // CJK, Kana, Hangul, fullwidth punctuation, and Extension B.
        '中', '文', '更', '纱', '黑', '体', 'あ', 'カ', '한', '글', '、', '。', '，', '（', '）',
        '\u{3000}', '𠀀',
        // Emoji and symbols (BMP and SMP).
        '😀', '🎨', '🔥', '❤', '✨', '🚀', '🦀', '🖥', '🇨', '🇳',
    ] {
        assert!(
            !is_bidi_format_char(ch),
            "safe char U+{:04X} ({ch:?}) falsely flagged as Bidi/format",
            ch as u32
        );
    }
}

#[test]
fn gtk_css_generators_neutralize_injected_preset_and_font_tokens() {
    use crate::gtk_css::{
        GtkVersion, generate_app_gtk_css, generate_clean_gtk3_user_css, generate_shell_gtk4_css,
    };

    let mut theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Standard, false);
    theme.preset_id = "bad*/\n} .nd-injected { color: #ff00ff; } /*\u{202E}\u{2066}\u{FEFF}".to_string();
    theme.ui_sans_family = "Sans\n} .nd-injected-font { font-size: 99px; }; /*".to_string();
    theme.cjk_fallback_family = "Cjk;\u{202E}}".to_string();
    theme.display_family = "Disp/*x*/".to_string();
    theme.mono_family = "Mono\r\n; } /*\u{200B}".to_string();

    let shell_css = generate_shell_gtk4_css(&theme);
    assert!(shell_css.contains("font-family: \"sans-serif\", \"sans-serif\", sans-serif;"));
    assert!(shell_css.contains("font-family: \"monospace\", \"sans-serif\", monospace;"));
    assert!(!shell_css.contains("nd-injected-font"));

    for css in [
        shell_css,
        generate_app_gtk_css(&theme, GtkVersion::Gtk4),
        generate_app_gtk_css(&theme, GtkVersion::Gtk3),
        generate_clean_gtk3_user_css(&theme),
    ] {
        let header = css.lines().next().unwrap_or("");
        assert!(header.starts_with("/* ") && header.ends_with(" */"));
        assert_eq!(header.matches("/*").count(), 1);
        assert_eq!(header.matches("*/").count(), 1);
        assert!(!header.chars().any(is_bidi_format_char));
        assert!(!header.chars().any(|c| c == '\r' || c == '\n'));
        assert!(
            css.lines().skip(1).all(|line| !line.contains(".nd-injected")),
            "injected preset_id escaped line-1 CSS comment"
        );
    }
}

#[test]
fn all_19_presets_containers_and_semantic_on_colors_meet_wcag_aaa() {
    use crate::all_presets;
    use crate::contrast::{Rgb, WCAG_AAA_NORMAL};

    let presets = all_presets();
    assert_eq!(presets.len(), 19);

    for preset in presets {
        for mode in ColorMode::ALL {
            let dark = mode.is_dark();
            let ink_pole = if dark { Rgb::WHITE } else { Rgb::BLACK };
            for eye_care in EyeCareMode::ALL {
                for opacity in [None, Some(MIN_OPACITY_OVERRIDE), Some(MAX_OPACITY_OVERRIDE)] {
                    let theme = preset.resolve_with_overrides(
                        mode,
                        eye_care,
                        false,
                        opacity,
                        None,
                    );
                    let r = &theme.roles;

                    // Semantic containers (`accent_container`, `secondary_container`) keep AAA
                    // contrast and matching polarity headroom against `ink_pole`.
                    for (label, fg, bg) in [
                        ("accent_container", r.on_accent_container, r.accent_container),
                        (
                            "secondary_container",
                            r.on_secondary_container,
                            r.secondary_container,
                        ),
                    ] {
                        let pole_cr = ink_pole.contrast_ratio(bg);
                        assert!(
                            pole_cr >= WCAG_AAA_NORMAL,
                            "{label} ink_pole headroom {pole_cr:.3} < 7.0 ({} {mode:?} {eye_care:?} op={opacity:?})",
                            preset.id
                        );
                        let fg_cr = fg.contrast_ratio(bg);
                        assert!(
                            fg_cr >= WCAG_AAA_NORMAL,
                            "{label} fg contrast {fg_cr:.3} < 7.0 ({} {mode:?} {eye_care:?} op={opacity:?})",
                            preset.id
                        );
                        let fg_lum = fg.relative_luminance();
                        let bg_lum = bg.relative_luminance();
                        assert!(
                            if dark { fg_lum > bg_lum } else { fg_lum < bg_lum },
                            "{label} polarity flipped ({} {mode:?} {eye_care:?} op={opacity:?})",
                            preset.id
                        );
                    }

                    // Solid semantic surfaces (`success`, `warning`, `error`) also carry AAA `on_*`.
                    for (label, fg, bg) in [
                        ("on_success/success", r.on_success, r.success),
                        ("on_warning/warning", r.on_warning, r.warning),
                        ("on_error/error", r.on_error, r.error),
                    ] {
                        let cr = fg.contrast_ratio(bg);
                        assert!(
                            cr >= WCAG_AAA_NORMAL,
                            "{label} contrast {cr:.3} < 7.0 ({} {mode:?} {eye_care:?} op={opacity:?})",
                            preset.id
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn extreme_surface_and_accent_presets_keep_container_aaa_and_polarity() {
    use crate::contrast::{Rgb, WCAG_AAA_NORMAL};

    let mut extreme = *default_preset();
    // Push dark surfaces and accents into the zone where a raw 0.18/0.22 mix breaches `L > 0.10`
    // (dropping white contrast below 7.0:1 and risking polarity flip to black).
    extreme.dark.surface = Rgb::hex("#525252");
    extreme.dark.surface_raised = Rgb::hex("#5e5e5e");
    extreme.dark.accent = Rgb::WHITE;
    extreme.dark.secondary = Rgb::WHITE;
    // Mirror on light mode: darker light surface + black accents pushing below `L < 0.30`.
    extreme.light.surface_sunken = Rgb::hex("#707070");
    extreme.light.background = Rgb::hex("#7a7a7a");
    extreme.light.surface = Rgb::hex("#848484");
    extreme.light.surface_raised = Rgb::hex("#909090");
    extreme.light.accent = Rgb::BLACK;
    extreme.light.secondary = Rgb::BLACK;

    for mode in ColorMode::ALL {
        let dark = mode.is_dark();
        let ink_pole = if dark { Rgb::WHITE } else { Rgb::BLACK };
        for eye_care in EyeCareMode::ALL {
            let theme = extreme.resolve(mode, eye_care, false);
            let r = &theme.roles;
            for (label, fg, bg) in [
                ("accent_container", r.on_accent_container, r.accent_container),
                (
                    "secondary_container",
                    r.on_secondary_container,
                    r.secondary_container,
                ),
            ] {
                let pole_cr = ink_pole.contrast_ratio(bg);
                let fg_cr = fg.contrast_ratio(bg);
                assert!(
                    pole_cr >= WCAG_AAA_NORMAL,
                    "extreme {label} ink_pole headroom {pole_cr:.3} < 7.0 ({mode:?} {eye_care:?})"
                );
                assert!(
                    fg_cr >= WCAG_AAA_NORMAL,
                    "extreme {label} fg contrast {fg_cr:.3} < 7.0 ({mode:?} {eye_care:?})"
                );
                let fg_lum = fg.relative_luminance();
                let bg_lum = bg.relative_luminance();
                assert!(
                    if dark { fg_lum > bg_lum } else { fg_lum < bg_lum },
                    "extreme {label} polarity flipped ({mode:?} {eye_care:?})"
                );
            }
        }
    }
}

#[test]
fn token_name_blocks_all_65_controls_checks_unicode_ws_and_byte_length_bounds() {
    let controls: Vec<char> = (0x00u8..=0x1Fu8)
        .map(char::from)
        .chain(std::iter::once('\x7F'))
        .chain((0x80u8..=0x9Fu8).map(char::from))
        .collect();
    assert_eq!(controls.len(), 65);
    for ch in controls {
        assert!(!is_bidi_format_char(ch), "control U+{:04X} in bidi set", ch as u32);
        let payload = format!("Font{ch}Name");
        assert!(
            !is_safe_token_name(&payload),
            "is_safe_token_name accepted control U+{:04X}",
            ch as u32
        );
    }

    // 18 non-control Unicode whitespace chars (ASCII space + Unicode Zs/Zl/Zp).
    const ALL_18_NON_CONTROL_WS: [char; 18] = [
        '\u{0020}', '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}',
        '\u{2004}', '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}',
        '\u{2028}', '\u{2029}', '\u{202F}', '\u{205F}',
    ];
    for ch in ALL_18_NON_CONTROL_WS {
        assert!(ch.is_whitespace() && !ch.is_control());
    }
    // NOTE: `is_safe_token_name` currently relies on `char::is_control()` and `is_bidi_format_char()`,
    // so Unicode line/paragraph separators U+2028 and U+2029 are NOT rejected even though some
    // CSS/INI/KDL parsers treat them as line breaks.
    assert!(is_safe_token_name("Font\u{2028}Name"));
    assert!(is_safe_token_name("Font\u{2029}Name"));

    // Byte-length boundary is strictly `<= 128` UTF-8 bytes (not chars).
    assert!(is_safe_token_name(&"a".repeat(128)));
    assert!(!is_safe_token_name(&"a".repeat(129)));
    assert!(is_safe_token_name(&"中".repeat(42))); // 126 UTF-8 bytes
    assert!(!is_safe_token_name(&"中".repeat(43))); // 129 UTF-8 bytes

    // `with_icon_theme` trims whitespace, clears on blank/None, and falls back on unsafe mutation.
    let mut theme = default_preset()
        .resolve(ColorMode::Light, EyeCareMode::Standard, false)
        .with_icon_theme(Some("  Adwaita  ".to_string()));
    assert_eq!(theme.effective_icon_theme(), "Adwaita");
    theme = theme.with_icon_theme(Some("   \t  ".to_string()));
    assert_eq!(theme.icon_theme_override, None);
    assert_eq!(theme.effective_icon_theme(), "Papirus-Light");
    theme.icon_theme_override = Some("Injected; }".to_string());
    assert_eq!(theme.effective_icon_theme(), "Papirus-Light");
}

#[test]
fn enum_slug_aliases_spacing_and_geometry_invariants_hold() {
    use crate::validate_single_language_copy;

    const {
        assert!(spacing::XS < spacing::S);
        assert!(spacing::S < spacing::M);
        assert!(spacing::M < spacing::L);
        assert!(spacing::L < spacing::XL);
    }

    for mode in ColorMode::ALL {
        assert_eq!(ColorMode::from_slug(mode.as_str()), Some(mode));
        for loc in UiLocale::ALL {
            validate_single_language_copy(loc, mode.label(loc)).unwrap();
        }
    }
    assert_eq!(ColorMode::from_slug("  NIGHT "), Some(ColorMode::Dark));
    assert_eq!(ColorMode::from_slug("Day"), Some(ColorMode::Light));
    assert_eq!(ColorMode::from_slug("dark\n"), Some(ColorMode::Dark));
    for bad in ["", "auto", "system", "dark\0", "invalid"] {
        assert_eq!(ColorMode::from_slug(bad), None);
    }

    for ec in EyeCareMode::ALL {
        assert_eq!(EyeCareMode::from_slug(ec.as_str()), Some(ec));
        for loc in UiLocale::ALL {
            validate_single_language_copy(loc, ec.label(loc)).unwrap();
        }
    }
    assert_eq!(EyeCareMode::from_slug("off"), Some(EyeCareMode::Standard));
    assert_eq!(EyeCareMode::from_slug("none"), Some(EyeCareMode::Standard));
    assert_eq!(
        EyeCareMode::from_slug("balanced"),
        Some(EyeCareMode::Comfort)
    );
    assert_eq!(EyeCareMode::from_slug("soft"), Some(EyeCareMode::Comfort));
    assert_eq!(
        EyeCareMode::from_slug("night-warm"),
        Some(EyeCareMode::NightWarm)
    );
    assert_eq!(
        EyeCareMode::from_slug("warm"),
        Some(EyeCareMode::NightWarm)
    );
    assert_eq!(EyeCareMode::from_slug("unknown"), None);

    for profile in CornerProfile::ALL {
        assert_eq!(CornerProfile::from_slug(profile.as_str()), Some(profile));
        let g = profile.geometry();
        assert!(g.rail_width_px > 0);
        assert!(g.island_radius_px > 0);
        assert!(g.border_width_px >= 1);
        assert!(g.window_radius_px >= g.card_radius_px);
        assert!(g.card_radius_px >= g.control_radius_px);
        assert!(g.pill_radius_px >= g.badge_radius_px);
        for loc in UiLocale::ALL {
            validate_single_language_copy(loc, profile.label(loc)).unwrap();
        }
    }
    assert_eq!(
        CornerProfile::from_slug("crisp"),
        Some(CornerProfile::ArchitecturalCrisp)
    );
    assert_eq!(
        CornerProfile::from_slug("rounded"),
        Some(CornerProfile::SoftTactile)
    );
    assert_eq!(
        CornerProfile::from_slug("hud"),
        Some(CornerProfile::TechnicalChamfer)
    );
    assert_eq!(CornerProfile::from_slug("flat"), None);
}

#[test]
fn all_19_presets_labels_and_taglines_are_single_language_pure() {
    use crate::{all_presets, validate_single_language_copy};

    let presets = all_presets();
    assert_eq!(presets.len(), 19);
    for preset in presets {
        let resolved = preset.resolve(ColorMode::Dark, EyeCareMode::Standard, false);
        for loc in UiLocale::ALL {
            let lbl = preset.label(loc);
            let tag = preset.tagline(loc);
            assert!(!lbl.is_empty(), "empty label for {}", preset.id);
            assert!(!tag.is_empty(), "empty tagline for {}", preset.id);
            validate_single_language_copy(loc, lbl)
                .unwrap_or_else(|e| panic!("preset {} label ({loc:?}): {e}", preset.id));
            validate_single_language_copy(loc, tag)
                .unwrap_or_else(|e| panic!("preset {} tagline ({loc:?}): {e}", preset.id));
            assert_eq!(resolved.label(loc), lbl);
        }
    }
}

#[test]
fn opacity_font_scale_and_builder_boundaries_handle_non_finite_and_serde_defaults() {
    // Non-finite and legacy tolerance edges for `resolve_opacity_override`.
    for bad in [f32::INFINITY, f32::NEG_INFINITY, f32::NAN] {
        assert_eq!(resolve_opacity_override(bad, None), None);
        assert_eq!(resolve_opacity_override(bad, Some(true)), None);
        assert_eq!(resolve_opacity_override(bad, Some(false)), None);
    }
    assert_eq!(resolve_opacity_override(-0.0, None), None);
    assert_eq!(
        resolve_opacity_override(-1.0, Some(true)),
        Some(MIN_OPACITY_OVERRIDE)
    );
    assert_eq!(
        resolve_opacity_override(MIN_OPACITY_OVERRIDE, None),
        Some(MIN_OPACITY_OVERRIDE)
    );
    assert_eq!(resolve_opacity_override(0.954, None), None);
    assert_eq!(resolve_opacity_override(0.946, None), None);
    assert_eq!(resolve_opacity_override(0.996, None), None);
    assert_eq!(resolve_opacity_override(0.94, None), Some(0.94));
    assert_eq!(resolve_opacity_override(0.96, None), Some(0.96));
    assert_eq!(resolve_opacity_override(0.99, None), Some(0.99));

    let preset = default_preset();
    // Positive elevation deltas preserved even when clamping opacity override to floor.
    let low_op = preset.resolve_with_overrides(
        ColorMode::Dark,
        EyeCareMode::Standard,
        true,
        Some(0.1),
        Some(f32::INFINITY),
    );
    assert_eq!(low_op.opacity_override, Some(MIN_OPACITY_OVERRIDE));
    assert_eq!(low_op.elevation.rail_opacity, MIN_OPACITY_OVERRIDE);
    assert!(low_op.elevation.deck_opacity >= low_op.elevation.rail_opacity);
    assert!(low_op.elevation.studio_opacity >= low_op.elevation.rail_opacity);
    assert!(low_op.elevation.osd_opacity >= low_op.elevation.rail_opacity);
    assert_eq!(low_op.font_scale, 1.0);
    assert!(low_op.reduced_motion);

    let high_scale = preset.resolve_with_overrides(
        ColorMode::Light,
        EyeCareMode::NightWarm,
        false,
        Some(f32::NEG_INFINITY),
        Some(10.0),
    );
    assert_eq!(high_scale.opacity_override, None);
    assert_eq!(high_scale.font_scale, MAX_FONT_SCALE);
    let min_scale = preset.resolve_with_overrides(
        ColorMode::Light,
        EyeCareMode::Comfort,
        false,
        None,
        Some(0.0),
    );
    assert_eq!(min_scale.font_scale, MIN_FONT_SCALE);

    // `with_font_overrides` enforces `6.0..=48.0` and clamps extreme `font_scale`.
    let mut t = preset.resolve(ColorMode::Dark, EyeCareMode::Standard, false);
    let orig_pt = t.mono_size_pt;
    t = t.with_font_overrides(None, None, Some(5.9));
    assert_eq!(t.mono_size_pt, orig_pt);
    t = t.with_font_overrides(None, None, Some(48.1));
    assert_eq!(t.mono_size_pt, orig_pt);
    t = t.with_font_overrides(None, None, Some(f32::INFINITY));
    assert_eq!(t.mono_size_pt, orig_pt);
    t = t.with_font_overrides(None, None, Some(6.0));
    assert_eq!(t.mono_size_pt, 6.0);
    t = t.with_font_overrides(None, None, Some(48.0));
    assert_eq!(t.mono_size_pt, 48.0);
    t.font_scale = 99.0;
    t = t.with_font_overrides(None, None, Some(10.0));
    assert_eq!(t.mono_size_pt, ((10.0 * MAX_FONT_SCALE) * 10.0).round() / 10.0);

    // Builder helpers update geometry and frost-ring state deterministically.
    let updated = t
        .with_corner_profile(CornerProfile::TechnicalChamfer)
        .with_optical_frost_ring(true);
    assert_eq!(updated.corner_profile, CornerProfile::TechnicalChamfer);
    assert_eq!(updated.geometry, CornerProfile::TechnicalChamfer.geometry());
    assert!(updated.optical_frost_ring);

    // `CornerGeometry` TOML without island fields uses backwards-compatible defaults (12, 8, 10).
    let legacy_toml = r#"
rail_width_px = 48
rail_radius_px = 0
window_radius_px = 12
deck_radius_px = 10
card_radius_px = 8
control_radius_px = 6
pill_radius_px = 6
badge_radius_px = 4
border_width_px = 1
accent_spine_px = 2
niri_focus_ring_px = 2
layout_gap_px = 12
"#;
    let parsed: CornerGeometry = toml::from_str(legacy_toml).expect("legacy CornerGeometry");
    assert_eq!(parsed.island_radius_px, 12);
    assert_eq!(parsed.island_margin_px, 8);
    assert_eq!(parsed.island_gap_px, 10);
}

#[test]
fn all_19_presets_maintain_monotonic_6_tier_elevation_ladder() {
    use crate::all_presets;

    for preset in all_presets() {
        for mode in ColorMode::ALL {
            for eye_care in EyeCareMode::ALL {
                let r = preset.resolve(mode, eye_care, false).roles;
                let lums = [
                    r.surface_sunken.relative_luminance(),
                    r.background.relative_luminance(),
                    r.surface_low.relative_luminance(),
                    r.surface_card.relative_luminance(),
                    r.surface_high.relative_luminance(),
                    r.surface_highest.relative_luminance(),
                ];
                for pair in lums.windows(2) {
                    assert!(
                        pair[1] >= pair[0],
                        "non-monotonic elevation ladder for {} ({mode:?} {eye_care:?}): {lums:?}",
                        preset.id
                    );
                }
            }
        }
    }
}
