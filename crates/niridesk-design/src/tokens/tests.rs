//! Unit tests for opacity override normalization and font/icon token injection guards.
//!
//! - **Owns**: Offline pure-logic tests for `tokens::{schema, resolver}`.

use super::*;
use crate::default_preset;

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
