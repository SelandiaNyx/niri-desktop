//! Focused pure-Rust unit tests for `routing_card` constants and `routing_card::sanitize`.
//!
//! Covers non-finite/boundary volume clamping, over-amplification ceilings, all 17 canonical
//! Unicode Bidi/invisible format characters, non-control C0/C1 controls, whitespace collapsing,
//! multi-byte scalar truncation, idempotence, `DEVICE_DISPLAY_MAX_CHARS` bounds, and localized
//! fallback labels without initializing GTK or calling PipeWire/Pulse.

use niridesk_ipc::UiLocale;

use super::PROFILE_DROPDOWN_MAX_CHARS;
use super::device_rows::ROUTING_COLUMN_MIN_WIDTH;
use super::sanitize::{
    DEVICE_DISPLAY_MAX_CHARS, MASTER_BASE_MAX_PERCENT, MASTER_OVERAMP_MAX_PERCENT, MIC_MAX_PERCENT,
    clamp_level_percent, format_device_display_name, master_max_percent, sanitize_display_text,
};

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

fn to_design_locale(loc: UiLocale) -> niridesk_design::UiLocale {
    match loc {
        UiLocale::ZhCn => niridesk_design::UiLocale::ZhCn,
        UiLocale::EnUs => niridesk_design::UiLocale::EnUs,
    }
}

fn assert_display_invariants(sanitized: &str, max_chars: usize) {
    assert!(sanitized.chars().count() <= max_chars, "exceeded {max_chars}: {sanitized:?}");
    assert!(!sanitized.starts_with(' '), "leading space: {sanitized:?}");
    assert!(!sanitized.ends_with(' '), "trailing space: {sanitized:?}");
    assert!(!sanitized.contains("  "), "double space: {sanitized:?}");
    assert!(!sanitized.ends_with(" …"), "space before ellipsis: {sanitized:?}");
    for ch in sanitized.chars() {
        assert!(!ch.is_control(), "leaked control {ch:?} in {sanitized:?}");
        assert!(
            !ALL_17_BIDI_CHARS.contains(&ch),
            "leaked bidi/invisible {ch:?} in {sanitized:?}"
        );
    }
}

#[test]
fn routing_constants_satisfy_layout_and_level_ordering() {
    assert_eq!(MASTER_BASE_MAX_PERCENT, 100);
    assert_eq!(MASTER_OVERAMP_MAX_PERCENT, 150);
    assert_eq!(MIC_MAX_PERCENT, 120);
    assert_eq!(DEVICE_DISPLAY_MAX_CHARS, 128);
    assert_eq!(master_max_percent(false), MASTER_BASE_MAX_PERCENT);
    assert_eq!(master_max_percent(true), MASTER_OVERAMP_MAX_PERCENT);
    const { assert!(MASTER_BASE_MAX_PERCENT < MIC_MAX_PERCENT) };
    const { assert!(MIC_MAX_PERCENT < MASTER_OVERAMP_MAX_PERCENT) };
    const { assert!(PROFILE_DROPDOWN_MAX_CHARS > 0) };
    const { assert!(ROUTING_COLUMN_MIN_WIDTH > 0) };
}

#[test]
fn level_clamping_handles_non_finite_signed_zero_and_overamp_bounds() {
    let quiet_neg_nan = f64::from_bits(0xFFF8_0000_0000_0001);
    let signaling_nan = f64::from_bits(0x7FF0_0000_0000_0001);
    let non_finite_or_neg = [
        f64::NAN,
        -f64::NAN,
        quiet_neg_nan,
        signaling_nan,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::MIN,
        -15.4,
        -0.6,
        -0.5,
        -0.4,
        -0.0,
    ];
    for bad in non_finite_or_neg {
        assert_eq!(clamp_level_percent(bad, master_max_percent(false)), 0, "{bad}");
        assert_eq!(clamp_level_percent(bad, master_max_percent(true)), 0, "{bad}");
        assert_eq!(clamp_level_percent(bad, MIC_MAX_PERCENT), 0, "{bad}");
    }

    assert_eq!(clamp_level_percent(99.6, master_max_percent(false)), 100);
    assert_eq!(clamp_level_percent(132.4, master_max_percent(false)), 100);
    assert_eq!(clamp_level_percent(132.4, master_max_percent(true)), 132);
    assert_eq!(clamp_level_percent(210.0, master_max_percent(true)), 150);
    assert_eq!(clamp_level_percent(145.0, MIC_MAX_PERCENT), 120);
}

#[test]
fn level_clamping_rounding_subnormals_and_extreme_caps() {
    assert_eq!(clamp_level_percent(0.0, MASTER_BASE_MAX_PERCENT), 0);
    assert_eq!(clamp_level_percent(f64::from_bits(1), MASTER_BASE_MAX_PERCENT), 0);
    assert_eq!(clamp_level_percent(f64::MIN_POSITIVE, MASTER_BASE_MAX_PERCENT), 0);
    assert_eq!(clamp_level_percent(0.49, MASTER_BASE_MAX_PERCENT), 0);
    assert_eq!(clamp_level_percent(0.5, MASTER_BASE_MAX_PERCENT), 1);
    assert_eq!(clamp_level_percent(49.499, MASTER_BASE_MAX_PERCENT), 49);
    assert_eq!(clamp_level_percent(49.5, MASTER_BASE_MAX_PERCENT), 50);
    assert_eq!(clamp_level_percent(99.4, MASTER_BASE_MAX_PERCENT), 99);
    assert_eq!(clamp_level_percent(99.5, MASTER_BASE_MAX_PERCENT), 100);
    assert_eq!(clamp_level_percent(119.4, MIC_MAX_PERCENT), 119);
    assert_eq!(clamp_level_percent(119.5, MIC_MAX_PERCENT), 120);
    assert_eq!(clamp_level_percent(120.5, MIC_MAX_PERCENT), 120);
    assert_eq!(clamp_level_percent(149.4, MASTER_OVERAMP_MAX_PERCENT), 149);
    assert_eq!(clamp_level_percent(149.5, MASTER_OVERAMP_MAX_PERCENT), 150);
    assert_eq!(clamp_level_percent(f64::MAX, MASTER_OVERAMP_MAX_PERCENT), 150);

    // Zero ceiling always yields 0.
    for val in [0.0, 0.5, 1.0, 100.0, f64::MAX] {
        assert_eq!(clamp_level_percent(val, 0), 0);
    }

    // u16::MAX ceiling must not overflow or wrap.
    assert_eq!(clamp_level_percent(65_534.5, u16::MAX), u16::MAX);
    assert_eq!(clamp_level_percent(f64::from(u16::MAX) + 25.0, u16::MAX), u16::MAX);
    assert_eq!(clamp_level_percent(f64::MAX, u16::MAX), u16::MAX);
}

#[test]
fn level_clamping_is_monotonic_and_bounded_across_finite_samples() {
    let samples = [
        -100.0, -1.0, -0.0, 0.0, 0.25, 0.5, 12.3, 50.0, 99.6, 100.0, 119.9, 120.0, 149.6, 150.0,
        300.0,
    ];
    for max in [0, MASTER_BASE_MAX_PERCENT, MIC_MAX_PERCENT, MASTER_OVERAMP_MAX_PERCENT] {
        let mut prev = 0_u16;
        for &val in &samples {
            let clamped = clamp_level_percent(val, max);
            assert!(clamped <= max);
            assert!(clamped >= prev, "not monotonic at {val} for max {max}");
            prev = clamped;
        }
    }
}

#[test]
fn sanitize_strips_all_17_bidi_and_invisible_format_chars() {
    for ch in ALL_17_BIDI_CHARS {
        let wrapped = format!("Mic{ch}Pro");
        assert_eq!(sanitize_display_text(&wrapped, 32), "MicPro", "char {ch:?}");
        let spaced = format!("Mic {ch} Pro");
        assert_eq!(sanitize_display_text(&spaced, 32), "Mic Pro", "spaced {ch:?}");
        assert_eq!(sanitize_display_text(&ch.to_string(), 32), "", "solo {ch:?}");
        assert_eq!(
            sanitize_display_text(&format!(" \t{ch}\r\n "), 32),
            "",
            "ws+bidi {ch:?}"
        );
    }
}

#[test]
fn sanitize_strips_non_whitespace_c0_and_c1_controls() {
    // Excludes CR/LF/TAB (tested as separators) and VT/FF/NEL (U+000B, U+000C, U+0085),
    // which are both `is_control()` and `is_whitespace()` in Unicode.
    let non_ws_controls = ('\u{0000}'..='\u{0008}')
        .chain('\u{000E}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{0084}')
        .chain('\u{0086}'..='\u{009F}');

    let mut count = 0_usize;
    for ch in non_ws_controls {
        count += 1;
        let out = sanitize_display_text(&format!("DAC{ch}Out"), 32);
        assert_eq!(out, "DACOut", "control {ch:?}");
        assert_display_invariants(&out, 32);
    }
    assert_eq!(count, 59);
}

#[test]
fn sanitize_collapses_linebreaks_tabs_and_unicode_whitespace() {
    let nasty = "  USB\r\n\t\u{00A0}\u{202E}Headset\u{2066}\x07\x1b \u{200F}Pro\u{061C}  ";
    assert_eq!(sanitize_display_text(nasty, 64), "USB Headset Pro");

    let unicode_ws = "\u{1680}\u{2000}Alpha\u{2003}\u{2028}Beta\u{2029}\u{202F}Gamma\u{205F}\u{3000}Delta\r\n\t";
    let out = sanitize_display_text(unicode_ws, 64);
    assert_eq!(out, "Alpha Beta Gamma Delta");
    assert_display_invariants(&out, 64);

    assert_eq!(sanitize_display_text("Line1\rLine2\nLine3\tLine4", 64), "Line1 Line2 Line3 Line4");
    assert_eq!(sanitize_display_text("   \t\r\n\u{00A0}\u{3000}  ", 64), "");
}

#[test]
fn sanitize_truncates_scalar_safely_and_handles_edge_caps() {
    assert_eq!(sanitize_display_text("", 0), "");
    assert_eq!(sanitize_display_text("anything", 0), "");
    assert_eq!(sanitize_display_text("", 1), "");
    assert_eq!(sanitize_display_text("a", 1), "a");
    assert_eq!(sanitize_display_text(" a ", 1), "a");
    assert_eq!(sanitize_display_text("a\u{202E}", 1), "a");
    assert_eq!(sanitize_display_text("a ", 1), "a");
    assert_eq!(sanitize_display_text("hello", 1), "…");
    assert_eq!(sanitize_display_text("a b", 1), "…");
    assert_eq!(sanitize_display_text("a\u{202E}b", 1), "…");
    assert_eq!(sanitize_display_text("   \u{200B}  ", 1), "");

    // Multi-byte CJK and 4-byte emoji scalar boundaries (never split UTF-8 bytes).
    assert_eq!(sanitize_display_text("🎧", 1), "🎧");
    assert_eq!(sanitize_display_text("🎧a", 1), "…");
    assert_eq!(sanitize_display_text("🎧é声", 3), "🎧é声");
    assert_eq!(sanitize_display_text("🎧é声a", 3), "🎧é…");
    assert_eq!(sanitize_display_text("内置立体声扬声器", 4), "内置立…");
    assert_eq!(sanitize_display_text("内置立体", 4), "内置立体");

    // Truncation immediately around word separator spaces.
    assert_eq!(sanitize_display_text("Alpha Beta", 5), "Alph…");
    assert_eq!(sanitize_display_text("Alpha Beta", 6), "Alpha…");
    assert_eq!(sanitize_display_text("Alpha Beta", 7), "Alpha…");
    assert_eq!(sanitize_display_text("Alpha Beta", 8), "Alpha B…");
    assert_eq!(sanitize_display_text("Alpha Beta", 10), "Alpha Beta");
    assert_eq!(sanitize_display_text("Alpha Beta", 11), "Alpha Beta");

    // Dropped trailing control/Bidi/space must not trigger spurious ellipsis.
    assert_eq!(sanitize_display_text("Alpha \x07", 5), "Alpha");
    assert_eq!(sanitize_display_text("Alpha\u{200B}", 5), "Alpha");
    assert_eq!(sanitize_display_text("Alpha\u{200B}Z", 5), "Alph…");

    // Exact DEVICE_DISPLAY_MAX_CHARS boundary with ASCII and CJK scalars.
    let ascii_exact = "x".repeat(DEVICE_DISPLAY_MAX_CHARS);
    assert_eq!(sanitize_display_text(&ascii_exact, DEVICE_DISPLAY_MAX_CHARS), ascii_exact);
    let ascii_over = "x".repeat(DEVICE_DISPLAY_MAX_CHARS + 1);
    let ascii_trunc = sanitize_display_text(&ascii_over, DEVICE_DISPLAY_MAX_CHARS);
    assert_eq!(ascii_trunc.chars().count(), DEVICE_DISPLAY_MAX_CHARS);
    assert!(ascii_trunc.ends_with('…'));

    let cjk_over = "声".repeat(DEVICE_DISPLAY_MAX_CHARS + 5);
    let cjk_trunc = sanitize_display_text(&cjk_over, DEVICE_DISPLAY_MAX_CHARS);
    assert_eq!(cjk_trunc.chars().count(), DEVICE_DISPLAY_MAX_CHARS);
    assert!(cjk_trunc.ends_with('…'));
}

#[test]
fn sanitize_satisfies_invariants_and_idempotence_across_caps() {
    let raw = "  \u{202E}one   two\r\n\tthree\u{200B}   四五六   🎧🎤  ";
    for cap in 0..=40 {
        let once = sanitize_display_text(raw, cap);
        assert_display_invariants(&once, cap);
        let twice = sanitize_display_text(&once, cap);
        assert_eq!(twice, once, "not idempotent at cap {cap}");
    }
}

#[test]
fn format_device_display_name_handles_fallbacks_numbering_and_sanitization() {
    let empty_inputs = ["", "   \r\n\t\u{00A0}", "\u{202E}\u{2066}\r\n\t\x00\u{200E}"];
    for raw in empty_inputs {
        for idx in [0_usize, 1, 9] {
            for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
                let d_loc = to_design_locale(loc);
                let out_lbl = format_device_display_name(raw, false, idx, loc);
                let in_lbl = format_device_display_name(raw, true, idx, loc);
                assert!(!out_lbl.is_empty());
                assert!(!in_lbl.is_empty());
                assert_eq!(
                    niridesk_design::validate_single_language_copy(d_loc, &out_lbl),
                    Ok(())
                );
                assert_eq!(
                    niridesk_design::validate_single_language_copy(d_loc, &in_lbl),
                    Ok(())
                );
                let expected_num = format!("#{}", idx + 1);
                assert!(out_lbl.ends_with(&expected_num), "{out_lbl:?}");
                assert!(in_lbl.ends_with(&expected_num), "{in_lbl:?}");
            }
        }
    }

    assert_eq!(
        format_device_display_name("", false, 0, UiLocale::EnUs),
        "Audio Output #1"
    );
    assert_eq!(
        format_device_display_name("", true, 2, UiLocale::EnUs),
        "Audio Input #3"
    );
    assert_eq!(
        format_device_display_name("", false, 0, UiLocale::ZhCn),
        "音频输出 #1"
    );
    assert_eq!(
        format_device_display_name("", true, 2, UiLocale::ZhCn),
        "音频输入 #3"
    );

    assert_eq!(
        format_device_display_name("WH-1000XM5\nStereo", false, 0, UiLocale::EnUs),
        "WH-1000XM5 Stereo"
    );
    assert_eq!(
        format_device_display_name("  \u{202E}USB\tMic\x07  ", true, 4, UiLocale::ZhCn),
        "USB Mic"
    );

    let long_raw = "Realtek HD Audio ".repeat(15);
    let long_disp = format_device_display_name(&long_raw, false, 0, UiLocale::EnUs);
    assert_display_invariants(&long_disp, DEVICE_DISPLAY_MAX_CHARS);
    assert!(long_disp.ends_with('…'));
}
