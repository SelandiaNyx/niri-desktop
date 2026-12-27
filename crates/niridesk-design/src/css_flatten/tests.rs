//! Unit tests for GTK 4.12 static CSS flattening, color parsing, and premultiplied OKLab mixing.
//!
//! ## What This Module Owns
//! - Regression tests for premultiplied OKLab mixing, `:root`/`var(--*)`/`color-mix(...)`
//!   flattening, unknown-token rejection, non-ASCII hex guards, nested-paren fallbacks, and
//!   non-finite float sanitization.
//! - Exhaustive edge-case coverage across canonical 17 Bidi/invisible format characters, 65
//!   C0/DEL/C1 controls, Unicode whitespace, malformed CSS/color/UTF-8 boundaries, and preset
//!   flattening via `flatten_niridesk_css`.
//!
//! ## What This Module Does NOT Own
//! - Production CSS flattening code or cross-preset stylesheet integration tests (`gtk_css/`).
//!
//! ## Safety & Degradation Boundaries
//! - Pure in-memory tests with zero filesystem, network, GTK display, or env-var side effects.
//! - Real production quirks discovered during test authoring are documented inline with `NOTE:`.

use crate::contrast::Rgb;
use crate::presets::default_preset;
use crate::tokens::{ColorMode, EyeCareMode};

use super::color_mix::{find_matching_paren, parse_color_mix_component};
use super::{
    CssFlattenError, FORBIDDEN_GTK416_CSS_TOKENS, find_gtk416_css_tokens, flatten_gtk4_css,
    flatten_niridesk_css, format_css_color, mix_oklab_premul, parse_css_color,
};

type ColorCase<'a> = (&'a str, Option<(Rgb, f64)>);
type MixComponentCase<'a> = (&'a str, Option<((Rgb, f64), Option<f64>)>);
type FlattenErrorCase<'a> = (&'a str, CssFlattenError);
type TokenSlice = Vec<(&'static str, String)>;

/// Exact canonical 17 Unicode Bidi override/isolate/mark and invisible format scalar values.
const CANONICAL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// Non-control Unicode whitespace characters outside ASCII `0x20`.
const UNICODE_NON_CONTROL_WS: [char; 17] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{3000}',
];

const _: () = {
    assert!(CANONICAL_17_BIDI.len() == 17);
    let mut i = 1;
    while i < CANONICAL_17_BIDI.len() {
        assert!(CANONICAL_17_BIDI[i - 1] < CANONICAL_17_BIDI[i]);
        i += 1;
    }

    assert!(FORBIDDEN_GTK416_CSS_TOKENS.len() == 4);
    let mut t = 0;
    while t < FORBIDDEN_GTK416_CSS_TOKENS.len() {
        let bytes = FORBIDDEN_GTK416_CSS_TOKENS[t].as_bytes();
        assert!(!bytes.is_empty());
        let mut b = 0;
        while b < bytes.len() {
            assert!(bytes[b].is_ascii());
            assert!(!bytes[b].is_ascii_uppercase());
            b += 1;
        }
        t += 1;
    }
};

fn all_65_c0_del_c1_controls() -> Vec<char> {
    let mut controls = Vec::with_capacity(65);
    for cp in 0x00u32..=0x1Fu32 {
        controls.push(char::from_u32(cp).expect("valid C0 scalar"));
    }
    controls.push('\u{007F}');
    for cp in 0x80u32..=0x9Fu32 {
        controls.push(char::from_u32(cp).expect("valid C1 scalar"));
    }
    assert_eq!(controls.len(), 65);
    controls
}

fn assert_color_approx(actual: Option<(Rgb, f64)>, expected: Option<(Rgb, f64)>, ctx: &str) {
    match (actual, expected) {
        (None, None) => {}
        (Some((ar, aa)), Some((er, ea))) => {
            assert_eq!(ar, er, "rgb mismatch for {ctx:?}");
            assert!((aa - ea).abs() < 1e-6, "alpha mismatch for {ctx:?}: {aa} vs {ea}");
        }
        (a, e) => panic!("color mismatch for {ctx:?}: got {a:?}, expected {e:?}"),
    }
}

#[test]
fn premul_oklab_mix_with_transparent_preserves_rgb_and_scales_alpha() {
    let red = Rgb::from_hex("#e05252").expect("valid hex");
    let mixed = mix_oklab_premul((red, 1.0), (Rgb::BLACK, 0.0), 0.46, 0.54);
    assert_eq!(mixed, "rgba(224, 82, 82, 0.460)");

    let zero = mix_oklab_premul((red, 1.0), (Rgb::BLACK, 0.0), 0.0, 1.0);
    assert_eq!(zero, "rgba(0, 0, 0, 0.000)");
}

#[test]
fn premul_oklab_mix_with_translucent_border_and_black_matches_spec() {
    let danger = (Rgb::from_hex("#e05252").expect("valid hex"), 1.0);
    let border = parse_css_color("rgba(255, 255, 255, 0.16)").expect("valid rgba");
    let mixed = mix_oklab_premul(danger, border, 0.48, 0.52);
    assert!(
        mixed.starts_with("rgba("),
        "expected translucent rgba(), got {mixed}"
    );
    let (rgb, a) = parse_css_color(&mixed).expect("valid mixed rgba");
    // Combined alpha = 1.0 * 0.48 + 0.16 * 0.52 = 0.5632
    assert!((a - 0.563).abs() < 0.01, "unexpected alpha {a}");
    assert!(
        rgb.r > rgb.g && rgb.r > rgb.b,
        "should remain distinctly red: {rgb}"
    );

    let accent = (Rgb::from_hex("#39c5bb").expect("valid hex"), 1.0);
    let shaded = mix_oklab_premul(accent, (Rgb::BLACK, 1.0), 0.82, 0.18);
    assert!(
        shaded.starts_with('#'),
        "opaque mix must emit #rrggbb: {shaded}"
    );
    assert_eq!(shaded, accent.0.mix(Rgb::BLACK, 0.18).to_hex());
}

#[test]
fn flatten_resolves_vars_nested_rgba_color_mix_and_strips_root() {
    let tokens: TokenSlice = vec![
        ("--nd-accent", "#39c5bb".to_string()),
        ("--nd-border-strong", "rgba(255, 255, 255, 0.16)".to_string()),
    ];
    let input = r#"
:root {
  --nd-accent: #39c5bb;
}
.card {
  border-color: color-mix(in oklab, var(--nd-accent) 48%, var(--nd-border-strong));
  box-shadow: 0 0 0 3px color-mix(in oklab, var(--nd-accent) 22%, transparent), inset 0 1px 0 var(--nd-accent);
}
"#;
    let out = flatten_gtk4_css(input, &tokens).expect("flatten succeeds");
    assert!(
        find_gtk416_css_tokens(&out).is_empty(),
        "residual tokens: {out}"
    );
    assert!(out.contains("rgba(57, 197, 187, 0.220)"));
    assert!(out.contains("inset 0 1px 0 #39c5bb;"));
}

#[test]
fn flatten_rejects_unknown_token_fail_closed() {
    let err = flatten_gtk4_css(".x { color: var(--nd-does-not-exist); }", &[]).unwrap_err();
    assert_eq!(
        err,
        CssFlattenError::UnknownToken("--nd-does-not-exist".to_string())
    );
}

#[test]
fn parse_css_color_rejects_non_ascii_hex_without_panicking() {
    assert_eq!(parse_css_color("#中"), None);
    assert_eq!(parse_css_color("#你好ab"), None);
    assert_eq!(parse_css_color("#🔥"), None);
    assert_eq!(parse_css_color("#112233🔥"), None);
}

#[test]
fn substitute_css_vars_handles_nested_parentheses_in_fallback() {
    let out = flatten_gtk4_css(".x { color: var(--missing, rgba(0, 0, 0, 0.5)); }", &[])
        .expect("balanced fallback parses");
    assert_eq!(out, ".x { color: rgba(0, 0, 0, 0.5); }");
}

#[test]
fn format_css_color_sanitizes_nan_and_infinities() {
    let accent = Rgb::hex("#39c5bb");
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(format_css_color(accent, bad), "rgba(0, 0, 0, 0.000)");
    }
    assert_eq!(format_css_color(accent, 1.0), "#39c5bb");
    assert_eq!(format_css_color(accent, 0.5), "rgba(57, 197, 187, 0.500)");
}

#[test]
fn mix_oklab_premul_sanitizes_non_finite_weights_and_alphas() {
    let red = Rgb::hex("#e05252");
    let blue = Rgb::hex("#3b82f6");
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(
            mix_oklab_premul((red, 1.0), (blue, 1.0), bad, bad),
            "rgba(0, 0, 0, 0.000)"
        );
        assert_eq!(
            mix_oklab_premul((red, 1.0), (blue, 1.0), bad, 0.5),
            "rgba(59, 130, 246, 0.500)"
        );
        let out_a1 = mix_oklab_premul((red, bad), (blue, 1.0), 0.5, 0.5);
        assert_eq!(out_a1, "rgba(59, 130, 246, 0.500)");
        let out_a2 = mix_oklab_premul((red, 1.0), (blue, bad), 0.5, 0.5);
        assert_eq!(out_a2, "rgba(224, 82, 82, 0.500)");
        assert_eq!(
            mix_oklab_premul((red, bad), (blue, bad), 0.5, 0.5),
            "rgba(0, 0, 0, 0.000)"
        );
    }
}

#[test]
fn parsers_reject_non_finite_floats() {
    assert_eq!(parse_css_color("rgba(255, 0, 0, NaN)"), None);
    assert_eq!(parse_css_color("rgba(NaN, 0, 0, 1)"), None);
    assert_eq!(parse_css_color("rgba(inf, 0, 0, 0.5)"), None);
    assert_eq!(parse_css_color("rgba(100%, 0%, 0%, inf%)"), None);
    assert_eq!(parse_color_mix_component("#ff0000 NaN%"), None);
    assert_eq!(parse_color_mix_component("inf% #0000ff"), None);
    assert_eq!(parse_color_mix_component("#ff0000 -inf%"), None);
}

#[test]
fn parse_css_color_covers_keywords_hex_lengths_rgb_and_malformed_inputs() {
    let cases: [ColorCase<'_>; 26] = [
        ("transparent", Some((Rgb::BLACK, 0.0))),
        ("  TRANSPARENT \t\r\n", Some((Rgb::BLACK, 0.0))),
        ("\u{00A0}Black\u{3000}", Some((Rgb::BLACK, 1.0))),
        ("WhItE", Some((Rgb::WHITE, 1.0))),
        ("#f0a", Some((Rgb::new(0xff, 0x00, 0xaa), 1.0))),
        ("#0F8", Some((Rgb::new(0x00, 0xff, 0x88), 1.0))),
        ("#39C5BB", Some((Rgb::new(0x39, 0xc5, 0xbb), 1.0))),
        ("#112233ff", Some((Rgb::new(0x11, 0x22, 0x33), 1.0))),
        ("#11223300", Some((Rgb::new(0x11, 0x22, 0x33), 0.0))),
        ("#11223380", Some((Rgb::new(0x11, 0x22, 0x33), 128.0 / 255.0))),
        ("RGB(10, 20, 30)", Some((Rgb::new(10, 20, 30), 1.0))),
        ("rgb(100%, 0%, 50%)", Some((Rgb::new(255, 0, 128), 1.0))),
        ("rgb(-10, 300, 12.6)", Some((Rgb::new(0, 255, 13), 1.0))),
        ("RgBa(12, 34, 56, 50%)", Some((Rgb::new(12, 34, 56), 0.5))),
        ("rgba(12, 34, 56, -0.5)", Some((Rgb::new(12, 34, 56), 0.0))),
        ("rgba(12, 34, 56, 1.5)", Some((Rgb::new(12, 34, 56), 1.0))),
        ("rgba(12, 34, 56, 150%)", Some((Rgb::new(12, 34, 56), 1.0))),
        ("", None),
        ("#", None),
        ("#12", None),
        ("#1234", None),
        ("#12345", None),
        ("#123456789", None),
        ("#ggg", None),
        ("rgb(1, 2)", None),
        ("rgb(255 0 0 / 0.5)", None),
    ];
    for (raw, expected) in cases {
        assert_color_approx(parse_css_color(raw), expected, raw);
    }

    assert_eq!(parse_css_color("rgb(1, 2, 3, 4)"), None);
    assert_eq!(parse_css_color("rgba(1, 2, 3)"), None);
    assert_eq!(parse_css_color("rgba(1, 2, 3, 0.5, 1)"), None);
    assert_eq!(parse_css_color("rgba(1, 2, 3, 0.5"), None);
    assert_eq!(parse_css_color("rgb(1, 2, 3) junk"), None);
    assert_eq!(parse_css_color("112233"), None);

    // 8-digit hex alpha must reject leading `'+'` / `'-'` just like `Rgb::from_hex`.
    assert_eq!(parse_css_color("#112233+f"), None);
    assert_eq!(parse_css_color("#112233-f"), None);
    assert_eq!(parse_css_color("#+12233ff"), None);
}

#[test]
fn parse_css_color_handles_bidi_c0_c1_and_unicode_whitespace() {
    for ch in CANONICAL_17_BIDI {
        let prefixed = format!("{ch}#39c5bb");
        let suffixed = format!("#39c5bb{ch}");
        let embedded = format!("#39{ch}c5bb");
        assert_eq!(parse_css_color(&prefixed), None, "bidi prefix {ch:?}");
        assert_eq!(parse_css_color(&suffixed), None, "bidi suffix {ch:?}");
        assert_eq!(parse_css_color(&embedded), None, "bidi embedded {ch:?}");
    }

    for ch in all_65_c0_del_c1_controls() {
        let wrapped = format!("{ch}#fff");
        if ch.is_whitespace() {
            // `str::trim()` strips ASCII whitespace (`\t`, `\n`, `\x0B`, `\x0C`, `\r`) and NEL (`\u{0085}`).
            assert_color_approx(
                parse_css_color(&wrapped),
                Some((Rgb::WHITE, 1.0)),
                &format!("ws control {ch:?}"),
            );
        } else {
            assert_eq!(parse_css_color(&wrapped), None, "control {ch:?}");
        }
    }

    for ws in UNICODE_NON_CONTROL_WS {
        let wrapped = format!("{ws}#0af{ws}");
        assert_color_approx(
            parse_css_color(&wrapped),
            Some((Rgb::new(0x00, 0xaa, 0xff), 1.0)),
            &format!("unicode ws {ws:?}"),
        );
    }
}

#[test]
fn format_css_color_and_mix_oklab_cover_boundaries_and_alpha_multiplier() {
    let accent = Rgb::hex("#39c5bb");
    assert_eq!(format_css_color(accent, 0.9995), "#39c5bb");
    assert_eq!(format_css_color(accent, 0.9994), "rgba(57, 197, 187, 0.999)");
    assert_eq!(format_css_color(accent, 0.0005), "rgba(0, 0, 0, 0.000)");
    assert_eq!(format_css_color(accent, 0.0006), "rgba(57, 197, 187, 0.001)");
    assert_eq!(format_css_color(accent, -1.0), "rgba(0, 0, 0, 0.000)");
    assert_eq!(format_css_color(accent, -0.0), "rgba(0, 0, 0, 0.000)");
    assert_eq!(format_css_color(accent, 2.5), "#39c5bb");

    let red = Rgb::hex("#ff0000");
    let blue = Rgb::hex("#0000ff");
    // CSS Color 5 §2.2: `sum < 1.0` scales output alpha by `sum`.
    let under_one = mix_oklab_premul((red, 1.0), (blue, 1.0), 0.2, 0.2);
    let (_, a_under) = parse_css_color(&under_one).expect("valid under-one mix");
    assert!((a_under - 0.4).abs() < 0.002, "got {under_one}");

    // `sum > 1.0` normalizes weights with `alpha_mult = 1.0`.
    let over_one = mix_oklab_premul((red, 1.0), (blue, 1.0), 1.0, 1.0);
    assert!(over_one.starts_with('#'), "expected opaque hex, got {over_one}");
    assert_eq!(over_one, mix_oklab_premul((red, 1.0), (blue, 1.0), 0.5, 0.5));

    // Zero or negative weights collapse cleanly to transparent black.
    assert_eq!(mix_oklab_premul((red, 1.0), (blue, 1.0), 0.0, 0.0), "rgba(0, 0, 0, 0.000)");
    assert_eq!(mix_oklab_premul((red, 1.0), (blue, 1.0), -0.5, -0.5), "rgba(0, 0, 0, 0.000)");
    assert_eq!(mix_oklab_premul((red, 0.0), (blue, 0.0), 0.5, 0.5), "rgba(0, 0, 0, 0.000)");
}

#[test]
fn parse_color_mix_component_covers_ordering_utf8_clamping_and_malformed() {
    let cases: [MixComponentCase<'_>; 12] = [
        ("#ff0000", Some(((Rgb::new(255, 0, 0), 1.0), None))),
        ("transparent", Some(((Rgb::BLACK, 0.0), None))),
        ("#ff0000 35%", Some(((Rgb::new(255, 0, 0), 1.0), Some(0.35)))),
        ("25% #00ff00", Some(((Rgb::new(0, 255, 0), 1.0), Some(0.25)))),
        (
            "rgba(10, 20, 30, 0.5) 40%",
            Some(((Rgb::new(10, 20, 30), 0.5), Some(0.4))),
        ),
        (
            "60% rgba(10, 20, 30, 0.5)",
            Some(((Rgb::new(10, 20, 30), 0.5), Some(0.6))),
        ),
        // Multi-byte Unicode whitespace separators must slice on char boundaries cleanly.
        ("#ff0000\u{3000}20%", Some(((Rgb::new(255, 0, 0), 1.0), Some(0.2)))),
        ("20%\u{00A0}#0000ff", Some(((Rgb::new(0, 0, 255), 1.0), Some(0.2)))),
        // Out-of-range finite percentages clamp to `0.0..=1.0`.
        ("#ff0000 120%", Some(((Rgb::new(255, 0, 0), 1.0), Some(1.0)))),
        ("#ff0000 -15%", Some(((Rgb::new(255, 0, 0), 1.0), Some(0.0)))),
        // NOTE: space before `%` splits `"50"` onto the color head and fails to parse.
        ("#ff0000 50 %", None),
        ("#ff0000 50", None),
    ];
    for (raw, expected) in cases {
        let actual = parse_color_mix_component(raw);
        match (actual, expected) {
            (None, None) => {}
            (Some(((ar, aa), ap)), Some(((er, ea), ep))) => {
                assert_eq!(ar, er, "rgb mismatch for {raw:?}");
                assert!((aa - ea).abs() < 1e-6, "alpha mismatch for {raw:?}");
                match (ap, ep) {
                    (None, None) => {}
                    (Some(a), Some(e)) => assert!((a - e).abs() < 1e-6, "pct mismatch for {raw:?}"),
                    _ => panic!("pct option mismatch for {raw:?}: {ap:?} vs {ep:?}"),
                }
            }
            (a, e) => panic!("component mismatch for {raw:?}: got {a:?}, expected {e:?}"),
        }
    }

    assert_eq!(parse_color_mix_component(""), None);
    assert_eq!(parse_color_mix_component("#ff0000 50%%"), None);
    assert_eq!(parse_color_mix_component("50% #中"), None);
    assert_eq!(parse_color_mix_component("\u{202E}#ff0000 50%"), None);
    assert_eq!(parse_color_mix_component("#ff0000 🔥%"), None);
}

#[test]
fn flatten_color_mix_and_matching_paren_edge_cases() {
    assert_eq!(find_matching_paren("a(b(c))d)"), Some(8));
    assert_eq!(find_matching_paren("你好(世界))"), Some("你好(世界)".len()));
    assert_eq!(find_matching_paren("((unclosed)"), None);

    let css = concat!(
        ".a { color: color-mix(  IN   OKLAB , #ff0000, #0000ff); ",
        "background: color-mix(in oklab, #ff0000 30%, transparent); ",
        "border-color: color-mix(in oklab, transparent, #00ff00 25%); ",
        "outline-color: color-mix(in oklab, #ff0000 0%, #0000ff 0%); }"
    );
    let out = flatten_gtk4_css(css, &[]).expect("valid color-mix batch");
    assert!(find_gtk416_css_tokens(&out).is_empty(), "residual: {out}");
    assert!(out.contains("rgba(255, 0, 0, 0.300)"));
    assert!(out.contains("rgba(0, 255, 0, 0.250)"));
    assert!(out.contains("rgba(0, 0, 0, 0.000)"));

    let errors: [FlattenErrorCase<'_>; 5] = [
        (
            ".a { color: color-mix(in oklab, #fff, #000; }",
            CssFlattenError::UnterminatedExpression("color-mix(...)"),
        ),
        (
            ".a { color: color-mix(in oklab, #fff); }",
            CssFlattenError::InvalidColorMix("in oklab, #fff".to_string()),
        ),
        (
            ".a { color: color-mix(in oklab, #fff, #000, #f00); }",
            CssFlattenError::InvalidColorMix("in oklab, #fff, #000, #f00".to_string()),
        ),
        (
            ".a { color: color-mix(in srgb, #fff, #000); }",
            CssFlattenError::InvalidColorMix("in srgb, #fff, #000".to_string()),
        ),
        // NOTE: prod limitation in `color_mix.rs`: nested `color-mix(...)` is not recursively evaluated.
        (
            ".a { color: color-mix(in oklab, color-mix(in oklab, #fff, #000), #f00); }",
            CssFlattenError::InvalidColorMix(
                "in oklab, color-mix(in oklab, #fff, #000), #f00".to_string(),
            ),
        ),
    ];
    for (input, expected) in errors {
        assert_eq!(flatten_gtk4_css(input, &[]), Err(expected), "input={input}");
    }

    // ASCII case-insensitive `COLOR-MIX(...)` is flattened cleanly.
    let upper = ".a { color: COLOR-MIX(in oklab, #fff, #000); }";
    let upper_out = flatten_gtk4_css(upper, &[]).expect("case-insensitive color-mix flattens");
    assert!(find_gtk416_css_tokens(&upper_out).is_empty(), "residual: {upper_out}");
    assert!(upper_out.contains("#"), "expected static hex color: {upper_out}");
}

#[test]
fn flatten_root_and_var_substitution_cover_fallbacks_utf8_and_quirks() {
    let tokens: TokenSlice = vec![
        ("--nd-a", "#112233".to_string()),
        ("--nd-a", "#445566".to_string()), // duplicate: first entry wins
        ("--nd-empty", String::new()),
    ];
    let css = concat!(
        ":root { --nd-a: #000; }\r\n",
        ":root { --nd-b: #fff; }\n",
        ".中文 { color: var(--nd-a, #999); ",
        "background: var(--missing, ); ",
        "border-color: var(--missing, color-mix(in oklab, #ff0000 50%, transparent)); ",
        "content: \"你好🔥\u{202E}\"; }"
    );
    let out = flatten_gtk4_css(css, &tokens).expect("flatten succeeds");
    assert!(!out.contains(":root"));
    assert!(out.contains("color: #112233;"));
    assert!(out.contains("background: ;"));
    assert!(out.contains("border-color: rgba(255, 0, 0, 0.500);"));
    assert!(out.contains("content: \"你好🔥\u{202E}\";"));

    // Unterminated `:root` and `var(` fail closed.
    assert_eq!(
        flatten_gtk4_css(":root", &[]),
        Err(CssFlattenError::UnterminatedExpression(":root block"))
    );
    assert_eq!(
        flatten_gtk4_css(":root { --a: 1;", &[]),
        Err(CssFlattenError::UnterminatedExpression(":root block"))
    );
    assert_eq!(
        flatten_gtk4_css(".x { color: var(--a; }", &[]),
        Err(CssFlattenError::UnterminatedExpression("var(...)"))
    );
    assert_eq!(
        flatten_gtk4_css(".x { color: var(--颜色); }", &[]),
        Err(CssFlattenError::UnknownToken("--颜色".to_string()))
    );

    // `:root` inside `/* ... */` comments and ident-prefixed `:root-like` are preserved.
    assert_eq!(
        flatten_gtk4_css("/* :root */ .x { color: red; }", &[]),
        Ok("/* :root */ .x { color: red; }".to_string())
    );
    assert_eq!(
        flatten_gtk4_css("/* :root */ :root { --a: 1; }\n.x { color: red; }", &[]),
        Ok("/* :root */ .x { color: red; }".to_string())
    );
    assert_eq!(
        flatten_gtk4_css(".my:root-like { color: red; }", &[]),
        Ok(".my:root-like { color: red; }".to_string())
    );
    // `var(` requires a non-ident boundary before it, so `myvar(--x)` is untouched.
    assert_eq!(
        flatten_gtk4_css(".x { background: myvar(--x); }", &[]),
        Ok(".x { background: myvar(--x); }".to_string())
    );
    assert_eq!(
        flatten_gtk4_css(".x { background: my-var(--x); }", &[]),
        Ok(".x { background: my-var(--x); }".to_string())
    );
    // NOTE: substitution is single-pass so `var(--m, var(--nd-a))` leaves inner `var(--nd-a)`.
    assert_eq!(
        flatten_gtk4_css(".x { color: var(--missing, var(--nd-a)); }", &tokens),
        Ok(".x { color: var(--nd-a); }".to_string())
    );
    // ASCII case-insensitive `:ROOT` and `VAR(--nd-a)` are flattened cleanly.
    let upper = ":ROOT { --x: 1; } .a { color: VAR(--nd-a); }";
    let upper_out = flatten_gtk4_css(upper, &tokens).expect("case-insensitive flatten ok");
    assert_eq!(upper_out, " .a { color: #112233; }");
    assert!(find_gtk416_css_tokens(&upper_out).is_empty());
}

#[test]
fn find_gtk416_css_tokens_is_case_insensitive_deduped_and_ordered() {
    let clean = ".card { color: #39c5bb; background: rgba(0, 0, 0, 0.500); }";
    assert!(find_gtk416_css_tokens(clean).is_empty());

    let mixed = "@MEDIA (prefers-color-scheme: dark) { :ROOT { --x: var(--a); } .b { color: COLOR-MIX(in oklab, #fff, #000); background: var(--b); } }";
    assert_eq!(
        find_gtk416_css_tokens(mixed),
        vec!["var(--", "color-mix(", ":root", "@media"]
    );

    // `@media` is not stripped by `flatten_gtk4_css` and remains flagged for GTK 4.12 audits.
    let media_only = "@media (min-width: 600px) { .x { color: #fff; } }";
    let flattened = flatten_gtk4_css(media_only, &[]).expect("no var/color-mix/root errors");
    assert_eq!(find_gtk416_css_tokens(&flattened), vec!["@media"]);
}

#[test]
fn flatten_niridesk_css_with_default_preset_dark_and_light_is_clean() {
    let snippet = concat!(
        ":root { --nd-accent: #000; }\n",
        ".nd-test-card { color: var(--nd-ink); ",
        "border-color: color-mix(in oklab, var(--nd-accent) 42%, transparent); }"
    );
    for mode in [ColorMode::Dark, ColorMode::Light] {
        let theme = default_preset().resolve(mode, EyeCareMode::Standard, false);
        let out = flatten_niridesk_css(snippet, &theme);
        assert!(
            find_gtk416_css_tokens(&out).is_empty(),
            "residual tokens for {mode:?}: {out}"
        );
        assert!(out.contains("color: #"));
        assert!(out.contains("border-color: rgba("));
    }
}
