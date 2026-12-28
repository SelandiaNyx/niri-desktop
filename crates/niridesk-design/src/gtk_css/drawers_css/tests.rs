//! Pure-Rust unit tests verifying `drawers_css` compile-time chunk assembly, brace/placeholder
//! grammar, GTK 4.12 flattening across all 19 presets × dark/light × eye-care × motion matrices,
//! non-finite float safety, Bidi/control/comment-breakout sanitization, and stock control geometry.
//!
//! Zero GTK display initialization, zero `env::set_var`, and zero hardcoded host paths.

use super::{
    DRAWERS_AND_STOCK_CSS, PARTS, TOTAL_LEN, osd_popovers, shell_controls, stock_controls,
    studio_omniray,
};
use crate::css_flatten::{
    CssFlattenError, FORBIDDEN_GTK416_CSS_TOKENS, find_gtk416_css_tokens, flatten_gtk4_css,
};
use crate::gtk_css::base_tokens::render_css_template;
use crate::gtk_css::{generate_shell_gtk4_css, niridesk_css_tokens};
use crate::presets::{PRESETS, all_presets, default_preset};
use crate::tokens::{ColorMode, CornerProfile, EyeCareMode, is_bidi_format_char};

type FloatPair = (Option<f32>, Option<f32>);
type TemplateCase = (&'static str, &'static str);

/// Canonical 17 Unicode Bidi / invisible format scalars.
const BIDI_INVISIBLE_17: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// Canonical 65 C0 (`0x00..=0x1F`), DEL (`0x7F`), and C1 (`0x80..=0x9F`) control scalars.
const C0_DEL_C1_65: [char; 65] = [
    '\u{0000}', '\u{0001}', '\u{0002}', '\u{0003}', '\u{0004}', '\u{0005}', '\u{0006}', '\u{0007}',
    '\u{0008}', '\u{0009}', '\u{000A}', '\u{000B}', '\u{000C}', '\u{000D}', '\u{000E}', '\u{000F}',
    '\u{0010}', '\u{0011}', '\u{0012}', '\u{0013}', '\u{0014}', '\u{0015}', '\u{0016}', '\u{0017}',
    '\u{0018}', '\u{0019}', '\u{001A}', '\u{001B}', '\u{001C}', '\u{001D}', '\u{001E}', '\u{001F}',
    '\u{007F}', '\u{0080}', '\u{0081}', '\u{0082}', '\u{0083}', '\u{0084}', '\u{0085}', '\u{0086}',
    '\u{0087}', '\u{0088}', '\u{0089}', '\u{008A}', '\u{008B}', '\u{008C}', '\u{008D}', '\u{008E}',
    '\u{008F}', '\u{0090}', '\u{0091}', '\u{0092}', '\u{0093}', '\u{0094}', '\u{0095}', '\u{0096}',
    '\u{0097}', '\u{0098}', '\u{0099}', '\u{009A}', '\u{009B}', '\u{009C}', '\u{009D}', '\u{009E}',
    '\u{009F}',
];

/// Complete 25 Unicode `White_Space` characters recognized by `char::is_whitespace`.
const UNICODE_WHITESPACE_25: [char; 25] = [
    '\u{0009}', '\u{000A}', '\u{000B}', '\u{000C}', '\u{000D}', '\u{0020}', '\u{0085}', '\u{00A0}',
    '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}', '\u{2006}',
    '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}', '\u{205F}',
    '\u{3000}',
];

/// Known substitution keys provided by `gtk_css::base_tokens::generate_shell_gtk4_css`.
const KNOWN_TEMPLATE_KEYS: &[&str] = &[
    "preset", "mode", "eye_care", "glass_sheen", "floating_rim", "island_rim",
    "specular_card", "specular_ctrl", "popover_bg", "popover_shadow", "tooltip_shadow",
    "tooltip_r", "island_bg", "island_r", "island_inner_r", "record_pulse_anim",
    "press_transform", "scrim_bg", "warn_tint", "sans", "cjk", "display", "mono",
    "base_px", "body_weight", "tnum_rule", "rail_bg", "border_w", "rail_r", "rail_w",
    "ctrl_r", "motion_fast", "spine_rule", "h_spine_rule", "deck_bg", "deck_r", "sh_y",
    "sh_blur", "sh_spread", "shadow_color", "gap", "card_r", "studio_bg", "headline_px",
    "headline_weight", "title_px", "overline_px", "tracking", "caption_px",
    "telem_sub_px", "telem_num_px", "telem_val_px", "pill_r", "osd_bg", "win_r", "badge_r",
];

/// Return the first delimiter-bounded CSS token that represents a non-finite float literal
/// (`NaN`, `inf`, `-inf`, `+inf`, `infinity`, with optional common CSS unit suffix).
/// Splits on all Unicode whitespace so NBSP / EM SPACE cannot hide non-finite literals.
fn find_non_finite_css_token(css: &str) -> Option<String> {
    for raw in css.split(|ch: char| {
        matches!(ch, ':' | ';' | '(' | ')' | ',' | '{' | '}') || ch.is_whitespace()
    }) {
        if raw.is_empty() {
            continue;
        }
        let lower = raw.to_ascii_lowercase();
        let trimmed = lower.trim_start_matches(['+', '-']);
        let stem = trimmed
            .strip_suffix("rem")
            .or_else(|| trimmed.strip_suffix("deg"))
            .or_else(|| trimmed.strip_suffix("rad"))
            .or_else(|| trimmed.strip_suffix("px"))
            .or_else(|| trimmed.strip_suffix("em"))
            .or_else(|| trimmed.strip_suffix("pt"))
            .or_else(|| trimmed.strip_suffix("ms"))
            .or_else(|| trimmed.strip_suffix('s'))
            .or_else(|| trimmed.strip_suffix('%'))
            .unwrap_or(trimmed);
        if matches!(stem, "nan" | "inf" | "infinity") {
            return Some(raw.to_string());
        }
    }
    None
}

fn find_unresolved_placeholder(css: &str) -> Option<&str> {
    let bytes = css.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'{'
            && idx + 1 < bytes.len()
            && (bytes[idx + 1].is_ascii_alphabetic() || bytes[idx + 1] == b'_')
            && let Some(end_rel) = css[idx + 1..].find('}')
        {
            return Some(&css[idx..=idx + 1 + end_rel]);
        }
    }
    None
}

/// Validate that every brace in a template fragment is either a balanced `{{`/`}}` literal CSS
/// brace or a single `{ident}` placeholder, returning all discovered placeholder names.
fn parse_and_validate_template_braces(tpl: &str) -> Vec<&str> {
    let bytes = tpl.as_bytes();
    let mut keys = Vec::new();
    let mut depth: usize = 0;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'{' if i + 1 < bytes.len() && bytes[i + 1] == b'{' => {
                depth += 1;
                i += 2;
            }
            b'}' if i + 1 < bytes.len() && bytes[i + 1] == b'}' => {
                assert!(depth > 0, "unmatched closing `}}}}` at byte {i}");
                depth -= 1;
                i += 2;
            }
            b'{' => {
                let rel_end = tpl[i + 1..]
                    .find('}')
                    .unwrap_or_else(|| panic!("unterminated placeholder at byte {i}"));
                let key = &tpl[i + 1..i + 1 + rel_end];
                assert!(
                    !key.is_empty()
                        && key
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || c == b'_'),
                    "invalid placeholder syntax `{{{key}}}` at byte {i}"
                );
                keys.push(key);
                i += rel_end + 2;
            }
            b'}' => panic!("stray unescaped closing `}}` at byte {i}"),
            _ => i += 1,
        }
    }
    assert_eq!(depth, 0, "unclosed literal `{{{{` block at end of fragment");
    keys
}

#[test]
fn drawers_css_compile_time_concat_chunks_and_brace_grammar_matrix() {
    const {
        assert!(PARTS.len() == 4);
        assert!(DRAWERS_AND_STOCK_CSS.len() == TOTAL_LEN);
        assert!(DRAWERS_AND_STOCK_CSS.len() == 14_309);
        assert!(PRESETS.len() == 19);
        assert!(FORBIDDEN_GTK416_CSS_TOKENS.len() == 4);
        assert!(BIDI_INVISIBLE_17.len() == 17);
        assert!(C0_DEL_C1_65.len() == 65);
        assert!(UNICODE_WHITESPACE_25.len() == 25);
        assert!(!studio_omniray::STUDIO_AND_OMNIRAY_CSS.is_empty());
        assert!(!osd_popovers::OSD_AND_POPOVERS_CSS.is_empty());
        assert!(!stock_controls::STOCK_CONTROLS_CSS.is_empty());
        assert!(!shell_controls::EXTENDED_SHELL_CONTROLS_CSS.is_empty());
    }

    let mut manual = String::new();
    for part in PARTS {
        assert!(part.ends_with('\n'), "each chunk must terminate cleanly on LF");
        assert!(!part.contains('\r'), "templates must use pure LF line endings");
        let part_keys = parse_and_validate_template_braces(part);
        for key in part_keys {
            assert!(
                KNOWN_TEMPLATE_KEYS.contains(&key),
                "unknown template placeholder `{{{key}}}` in drawers_css fragment"
            );
        }
        // Raw template must contain zero Bidi/invisible or unexpected C0/DEL/C1 control chars.
        for ch in part.chars() {
            assert!(
                !is_bidi_format_char(ch),
                "drawers_css contains Bidi/invisible U+{:04X}",
                ch as u32
            );
            assert!(
                !ch.is_control() || ch == '\n',
                "drawers_css contains unexpected control char U+{:04X}",
                ch as u32
            );
        }
        manual.push_str(part);
    }
    assert_eq!(DRAWERS_AND_STOCK_CSS, manual);

    // Exact per-chunk `color-mix(` distribution totals 3.
    assert_eq!(studio_omniray::STUDIO_AND_OMNIRAY_CSS.matches("color-mix(").count(), 1);
    assert_eq!(osd_popovers::OSD_AND_POPOVERS_CSS.matches("color-mix(").count(), 0);
    assert_eq!(stock_controls::STOCK_CONTROLS_CSS.matches("color-mix(").count(), 1);
    assert_eq!(shell_controls::EXTENDED_SHELL_CONTROLS_CSS.matches("color-mix(").count(), 1);
    assert_eq!(DRAWERS_AND_STOCK_CSS.matches("color-mix(").count(), 3);
}

#[test]
fn drawers_css_all_presets_modes_eyecare_and_motion_flatten_cleanly() {
    let presets = all_presets();
    assert_eq!(presets.len(), 19);

    let required_selectors = [
        "window.nd-studio-window",
        ".nd-headline",
        ".nd-tactile-slider trough",
        ".nd-omniray-entry",
        "list.nd-omniray-results",
        ".nd-osd-pill",
        ".nd-toast",
        "popover > contents",
        "tooltip.background",
        "switch:checked > slider",
        "entry:focus-within",
        "dropdown > button",
        "button.nd-action-btn.primary",
        ".nd-rail-capsule",
    ];

    let mut emitted = 0usize;
    for preset in presets {
        for mode in [ColorMode::Dark, ColorMode::Light] {
            for eye_care in [EyeCareMode::Standard, EyeCareMode::Comfort, EyeCareMode::NightWarm] {
                for reduced_motion in [false, true] {
                    let theme = preset.resolve(mode, eye_care, reduced_motion);
                    let css = generate_shell_gtk4_css(&theme);

                    let forbidden = find_gtk416_css_tokens(&css);
                    assert!(
                        forbidden.is_empty(),
                        "preset={} mode={mode:?} eye={eye_care:?} rm={reduced_motion} leaked {forbidden:?}",
                        preset.id
                    );
                    assert!(!css.contains("{{") && !css.contains("}}"));
                    assert_eq!(find_unresolved_placeholder(&css), None);
                    assert_eq!(css.matches('{').count(), css.matches('}').count());
                    assert_eq!(find_non_finite_css_token(&css), None);
                    for sel in required_selectors {
                        assert!(css.contains(sel), "missing selector `{sel}` for {}", preset.id);
                    }
                    if reduced_motion {
                        assert!(css.contains("transition: none;"));
                    }
                    emitted += 1;
                }
            }
        }
    }
    assert_eq!(emitted, 19 * 2 * 3 * 2);

    // NOTE: Minor style observations in `drawers_css` templates (not modified):
    // 1. `stock_controls.rs`: `entry:hover` sets `border-color: var(--nd-border-strong)`, matching resting `entry`.
    // 2. `shell_controls.rs`: `button.nd-icon-btn.active:active` is omitted from the accent-active block,
    //    so it falls back to `var(--nd-glass-press)` instead of `var(--nd-accent-active)`.
    assert!(
        stock_controls::STOCK_CONTROLS_CSS
            .contains("entry:hover,\nsearchentry:hover,\nspinbutton:hover {{\n  border-color: var(--nd-border-strong);\n}}")
    );
    assert!(!shell_controls::EXTENDED_SHELL_CONTROLS_CSS.contains("button.nd-icon-btn.active:active"));
}

#[test]
fn drawers_css_corner_profiles_tnum_and_spine_variants() {
    for profile in CornerProfile::ALL {
        for tnum in [true, false] {
            for spine_px in [0u16, 1, 2, 4] {
                let mut theme = default_preset()
                    .resolve(ColorMode::Dark, EyeCareMode::Comfort, false)
                    .with_corner_profile(profile);
                theme.tabular_numerals = tnum;
                theme.geometry.accent_spine_px = spine_px;

                let css = generate_shell_gtk4_css(&theme);
                assert!(find_gtk416_css_tokens(&css).is_empty());
                assert_eq!(find_unresolved_placeholder(&css), None);
                assert_eq!(css.matches('{').count(), css.matches('}').count());
                if spine_px > 0 {
                    assert!(css.contains(&format!("border-left: {spine_px}px solid ")));
                }
                let expect_tnum = if tnum {
                    "font-feature-settings: \"tnum\" 1;"
                } else {
                    "font-feature-settings: normal;"
                };
                assert!(css.contains(expect_tnum));
            }
        }
    }
}

#[test]
fn drawers_css_non_finite_and_extreme_float_safety_matrix() {
    assert_eq!(find_non_finite_css_token(DRAWERS_AND_STOCK_CSS), None);

    // Detector sanity across units, signs, and Unicode whitespace.
    for bad in [
        "opacity: NaN;",
        "min-height: infpx;",
        "min-height: -infrem;",
        "letter-spacing: +Infinityem;",
        "width:\u{00A0}NaNpt;",
        "transition-duration:\u{2003}infms;",
        "rgba(10, 20, 30, -inf)",
    ] {
        assert!(find_non_finite_css_token(bad).is_some(), "detector missed `{bad}`");
    }
    for ok in [
        "animation: nd-record-pulse 1800ms ease-in-out infinite;",
        "font-family: \"Inter\", sans-serif;",
        "/* info: radius 8px */",
    ] {
        assert_eq!(find_non_finite_css_token(ok), None, "detector false-positive on `{ok}`");
    }

    let overrides: [FloatPair; 6] = [
        (None, None),
        (Some(f32::NAN), Some(f32::NAN)),
        (Some(f32::INFINITY), Some(f32::NEG_INFINITY)),
        (Some(f32::NEG_INFINITY), Some(f32::INFINITY)),
        (Some(-10.0), Some(-5.0)),
        (Some(10.0), Some(f32::MAX)),
    ];
    for preset in all_presets() {
        for mode in [ColorMode::Dark, ColorMode::Light] {
            for (opacity_override, font_scale) in overrides {
                let theme = preset.resolve_with_overrides(
                    mode,
                    EyeCareMode::Comfort,
                    false,
                    opacity_override,
                    font_scale,
                );
                assert!(theme.base_size_px.is_finite());
                assert!(theme.overline_tracking_px.is_finite());
                assert!(theme.elevation.studio_opacity.is_finite());
                assert!(theme.elevation.osd_opacity.is_finite());
                assert!(theme.elevation.shadow_alpha.is_finite());
                let css = generate_shell_gtk4_css(&theme);
                assert_eq!(find_non_finite_css_token(&css), None);
            }
        }
    }

    // Direct field mutation bypasses resolver clamping; generator must still emit finite CSS.
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -0.0, f32::MAX] {
        let mut theme = default_preset().resolve(ColorMode::Light, EyeCareMode::Standard, false);
        theme.base_size_px = bad;
        theme.overline_tracking_px = bad;
        theme.elevation.rail_opacity = bad;
        theme.elevation.deck_opacity = bad;
        theme.elevation.studio_opacity = bad;
        theme.elevation.osd_opacity = bad;
        theme.elevation.shadow_alpha = bad;
        let css = generate_shell_gtk4_css(&theme);
        assert_eq!(find_non_finite_css_token(&css), None);
        for (_, val) in niridesk_css_tokens(&theme) {
            assert_eq!(find_non_finite_css_token(&val), None);
        }
    }
}

#[test]
fn drawers_css_sanitizes_bidi_controls_whitespace_and_comment_breakouts() {
    let bidi_all: String = BIDI_INVISIBLE_17.into_iter().collect();
    let ctrl_all: String = C0_DEL_C1_65.into_iter().collect();
    let ws_all: String = UNICODE_WHITESPACE_25.into_iter().collect();
    let overlong = "F".repeat(129);

    let mut theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Standard, false);
    theme.preset_id = format!("p */ body {{ color: red; }} /* {bidi_all}{ctrl_all}{ws_all}");
    theme.ui_sans_family = format!("Inter\"; background: red; /* {bidi_all}");
    theme.cjk_fallback_family = format!("CJK{ctrl_all}Font");
    theme.display_family = format!("Disp//Font{bidi_all}");
    theme.mono_family = overlong;

    let css = generate_shell_gtk4_css(&theme);
    let header = css.lines().next().unwrap_or("");
    assert_eq!(header.matches("*/").count(), 1, "comment header breakout: {header:?}");
    assert!(!header.chars().any(|c| c.is_control() || is_bidi_format_char(c)));
    assert!(!css.contains("background: red"));
    assert!(!css.contains("Disp//Font"));
    assert!(css.contains("font-family: \"sans-serif\", \"sans-serif\", sans-serif;"));
    assert!(css.contains("font-family: \"monospace\", \"sans-serif\", monospace;"));
    assert_eq!(css.matches('{').count(), css.matches('}').count());
}

#[test]
fn drawers_css_template_renderer_and_flattener_edge_cases() {
    let vars = [("a", "{b}"), ("b", "REPLACED"), ("c", "12px")];
    let cases: [TemplateCase; 7] = [
        ("", ""),
        ("{{color: red;}}", "{color: red;}"),
        ("single-pass: {a}", "single-pass: {b}"),
        ("unknown: {missing}", "unknown: {missing}"),
        ("trailing {", "trailing {"),
        ("font-size: {c}; /* 中文 {b} */", "font-size: 12px; /* 中文 REPLACED */"),
        ("nested {{{c}}}", "nested {12px}"),
    ];
    for (tpl, expected) in cases {
        assert_eq!(render_css_template(tpl, &vars), expected, "tpl={tpl:?}");
    }

    // `flatten_gtk4_css` error and fallback paths.
    let tokens = vec![("--nd-a", "#112233".to_string())];
    assert_eq!(
        flatten_gtk4_css(":root { --x: red;", &tokens),
        Err(CssFlattenError::UnterminatedExpression(":root block"))
    );
    assert_eq!(
        flatten_gtk4_css("color: var(--nd-a;", &tokens),
        Err(CssFlattenError::UnterminatedExpression("var(...)"))
    );
    assert_eq!(
        flatten_gtk4_css("color: var(--missing);", &tokens),
        Err(CssFlattenError::UnknownToken("--missing".to_string()))
    );
    assert_eq!(
        flatten_gtk4_css("color: var(--missing, #445566);", &tokens),
        Ok("color: #445566;".to_string())
    );
    assert!(matches!(
        flatten_gtk4_css("color: color-mix(in oklab, #fff 50%);", &tokens),
        Err(CssFlattenError::InvalidColorMix(_))
    ));

    // Case-insensitive forbidden token scan includes comment text.
    assert_eq!(
        find_gtk416_css_tokens("/* VAR(--x) COLOR-MIX( :ROOT @MEDIA */"),
        FORBIDDEN_GTK416_CSS_TOKENS.to_vec()
    );
}

#[test]
fn drawers_css_stock_control_geometry_and_popover_shell_invariants() {
    // Content-box math documented in `stock_controls.rs`:
    // switch outer = min + 2*padding + 2*border => 34+4+2=40 wide, 16+4+2=22 tall.
    // entry/dropdown outer height => 22+8+2=32 tall.
    const fn outer_dim(min: u16, padding: u16, border: u16) -> u16 {
        min + 2 * padding + 2 * border
    }
    assert_eq!(outer_dim(34, 2, 1), 40);
    assert_eq!(outer_dim(16, 2, 1), 22);
    assert_eq!(outer_dim(22, 4, 1), 32);
    let stock = stock_controls::STOCK_CONTROLS_CSS;
    assert!(stock.contains("min-width: 34px;\n  min-height: 16px;\n  padding: 2px;"));
    assert!(stock.contains("padding: 4px 10px;\n  min-height: 22px;"));

    // Outer `popover` shell must stay transparent to avoid double borders/padding.
    let osd = osd_popovers::OSD_AND_POPOVERS_CSS;
    assert!(osd.contains(
        "popover,\npopover.background {{\n  background-color: transparent;\n  background-image: none;\n  border: none;\n  box-shadow: none;\n  padding: 0;\n}}"
    ));
    assert!(osd.contains("popover > contents {{\n  background-color: {popover_bg};"));
}

#[test]
fn drawers_css_unicode_font_families_and_empty_fallbacks() {
    let mut theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Standard, false);
    theme.ui_sans_family = "   \t\u{200B}\u{FEFF}  ".to_string();
    theme.cjk_fallback_family = "思源黑体".to_string();
    theme.display_family = "".to_string();
    theme.mono_family = "JetBrains Mono\u{202E}".to_string();

    let css = generate_shell_gtk4_css(&theme);
    assert!(css.contains("font-family: \"sans-serif\", \"思源黑体\", sans-serif;"));
    assert!(css.contains("font-family: \"monospace\", \"思源黑体\", monospace;"));
    assert!(!css.chars().any(is_bidi_format_char));
    assert_eq!(css.matches('{').count(), css.matches('}').count());
}

#[test]
fn drawers_css_flattener_multiple_exprs_and_nested_var_fallback() {
    let tokens = vec![
        ("--nd-a", "#112233".to_string()),
        ("--nd-b", "#445566".to_string()),
    ];
    // NOTE: `flatten_gtk4_css` performs single-pass `var()` fallback substitution, so a nested
    // `var(--nd-b)` inside the fallback is emitted verbatim rather than recursively expanded.
    let out = flatten_gtk4_css(
        "border-color: var(--nd-a) var(--missing, var(--nd-b));",
        &tokens,
    )
    .unwrap();
    assert_eq!(out, "border-color: #112233 var(--nd-b);");

    let multi = flatten_gtk4_css(
        "background: linear-gradient(var(--nd-a), var(--nd-b));",
        &tokens,
    )
    .unwrap();
    assert_eq!(multi, "background: linear-gradient(#112233, #445566);");

    let empty_out = flatten_gtk4_css("", &tokens).unwrap();
    assert!(empty_out.is_empty());
}

#[test]
fn drawers_css_template_renderer_utf8_boundaries_and_empty_vars() {
    let empty: [(&str, &str); 0] = [];
    assert_eq!(render_css_template("/* 中文 */ {x} {{y}}", &empty), "/* 中文 */ {x} {y}");

    let vars = [("k", "★")];
    assert_eq!(render_css_template("前{k}后", &vars), "前★后");
    assert_eq!(render_css_template("{{{k}}}", &vars), "{★}");
    assert_eq!(render_css_template("{{{{}}}}", &vars), "{{}}");
    assert_eq!(render_css_template("unterminated {k", &vars), "unterminated {k");
}
