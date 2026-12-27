//! Focused pure-Rust unit tests for `routing_card` constants and `routing_card::sanitize`.
//!
//! Covers non-finite/subnormal/boundary volume clamping, over-amplification ceilings, all 17
//! canonical Unicode Bidi/invisible format characters, all 65 C0+C1+DEL controls, all 18
//! non-ASCII non-control Unicode whitespace characters, scalar-safe truncation, overflow /
//! saturation, idempotence, and single-language fallback labels without GTK or PipeWire/Pulse.

use niridesk_ipc::UiLocale;

use super::PROFILE_DROPDOWN_MAX_CHARS;
use super::device_rows::ROUTING_COLUMN_MIN_WIDTH;
use super::sanitize::{
    DEVICE_DISPLAY_MAX_CHARS, MASTER_BASE_MAX_PERCENT, MASTER_OVERAMP_MAX_PERCENT, MIC_MAX_PERCENT,
    clamp_level_percent, format_device_display_name, master_max_percent, sanitize_display_text,
};
use crate::domains::sanitize::sanitize_single_line;

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// All 18 non-ASCII, non-control Unicode whitespace characters (`char::is_whitespace() && !is_control()`).
const NON_CONTROL_UNICODE_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn all_65_controls() -> Vec<char> {
    let controls: Vec<char> = ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
        .collect();
    assert_eq!(controls.len(), 65);
    controls
}

fn to_design_locale(loc: UiLocale) -> niridesk_design::UiLocale {
    match loc {
        UiLocale::ZhCn => niridesk_design::UiLocale::ZhCn,
        UiLocale::EnUs => niridesk_design::UiLocale::EnUs,
    }
}

fn assert_display_invariants(sanitized: &str, max_chars: usize) {
    assert!(
        sanitized.chars().count() <= max_chars,
        "exceeded {max_chars}: {sanitized:?}"
    );
    assert!(!sanitized.starts_with(' '), "leading space: {sanitized:?}");
    assert!(!sanitized.ends_with(' '), "trailing space: {sanitized:?}");
    assert!(!sanitized.contains("  "), "double space: {sanitized:?}");
    assert!(
        !sanitized.ends_with(" …"),
        "space before ellipsis: {sanitized:?}"
    );
    for ch in sanitized.chars() {
        assert!(!ch.is_control(), "leaked control {ch:?} in {sanitized:?}");
        assert!(
            !ALL_17_BIDI_CHARS.contains(&ch),
            "leaked bidi/invisible {ch:?} in {sanitized:?}"
        );
        assert!(
            !NON_CONTROL_UNICODE_WS_18.contains(&ch),
            "leaked non-ASCII ws {ch:?} in {sanitized:?}"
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
    const { assert!(ROUTING_COLUMN_MIN_WIDTH * 2 <= 728) };
}

#[test]
fn level_clamping_handles_non_finite_signed_zero_and_overamp_bounds() {
    let quiet_neg_nan = f64::from_bits(0xFFF8_0000_0000_0001);
    let signaling_nan = f64::from_bits(0x7FF0_0000_0000_0001);
    let neg_subnormal = f64::from_bits(0x8000_0000_0000_0001);
    let non_finite_or_neg = [
        f64::NAN,
        -f64::NAN,
        quiet_neg_nan,
        signaling_nan,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::MIN,
        -f64::MAX,
        -15.4,
        -0.6,
        -0.500_000_1,
        -0.5,
        -0.4,
        -f64::MIN_POSITIVE,
        neg_subnormal,
        -0.0,
    ];
    for bad in non_finite_or_neg {
        assert_eq!(clamp_level_percent(bad, master_max_percent(false)), 0, "{bad}");
        assert_eq!(clamp_level_percent(bad, master_max_percent(true)), 0, "{bad}");
        assert_eq!(clamp_level_percent(bad, MIC_MAX_PERCENT), 0, "{bad}");
    }

    assert_eq!(clamp_level_percent(99.6, master_max_percent(false)), 100);
    assert_eq!(clamp_level_percent(100.5, master_max_percent(false)), 100);
    assert_eq!(clamp_level_percent(132.4, master_max_percent(false)), 100);
    assert_eq!(clamp_level_percent(132.4, master_max_percent(true)), 132);
    assert_eq!(clamp_level_percent(210.0, master_max_percent(true)), 150);
    assert_eq!(clamp_level_percent(145.0, MIC_MAX_PERCENT), 120);
}

#[test]
fn level_clamping_rounding_subnormals_and_extreme_caps() {
    assert_eq!(clamp_level_percent(0.0, MASTER_BASE_MAX_PERCENT), 0);
    assert_eq!(
        clamp_level_percent(f64::from_bits(1), MASTER_BASE_MAX_PERCENT),
        0
    );
    assert_eq!(
        clamp_level_percent(f64::MIN_POSITIVE, MASTER_BASE_MAX_PERCENT),
        0
    );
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
    assert_eq!(clamp_level_percent(150.499, MASTER_OVERAMP_MAX_PERCENT), 150);
    assert_eq!(clamp_level_percent(f64::MAX, MASTER_OVERAMP_MAX_PERCENT), 150);

    // Zero ceiling always yields 0.
    for val in [0.0, 0.5, 1.0, 100.0, f64::MAX] {
        assert_eq!(clamp_level_percent(val, 0), 0);
    }

    // `usize::MAX` and `1` ceilings saturate cleanly without overflow or wrap.
    assert_eq!(clamp_level_percent(0.49, 1), 0);
    assert_eq!(clamp_level_percent(0.5, 1), 1);
    assert_eq!(clamp_level_percent(1.5, 1), 1);
    assert_eq!(clamp_level_percent(0.5 - f64::EPSILON, MASTER_BASE_MAX_PERCENT), 0);
    assert_eq!(clamp_level_percent(65_533.5, u16::MAX - 1), u16::MAX - 1);
    assert_eq!(clamp_level_percent(65_534.4, u16::MAX), u16::MAX - 1);
    assert_eq!(clamp_level_percent(65_534.5, u16::MAX), u16::MAX);
    assert_eq!(
        clamp_level_percent(f64::from(u16::MAX) + 25.0, u16::MAX),
        u16::MAX
    );
    assert_eq!(clamp_level_percent(f64::from(u16::MAX) + 1e10, u16::MAX), u16::MAX);
    assert_eq!(clamp_level_percent(f64::MAX, u16::MAX), u16::MAX);
}

#[test]
fn level_clamping_is_monotonic_and_bounded_across_finite_samples() {
    let samples = [
        -100.0, -1.0, -0.5, -0.0, 0.0, 0.25, 0.499, 0.5, 12.3, 50.0, 99.6, 100.0, 119.9, 120.0,
        149.6, 150.0, 300.0, 65_534.5, 70_000.0, f64::MAX,
    ];
    for max in [
        0,
        MASTER_BASE_MAX_PERCENT,
        MIC_MAX_PERCENT,
        MASTER_OVERAMP_MAX_PERCENT,
        u16::MAX,
    ] {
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
fn sanitize_strips_all_17_bidi_chars_and_preserves_neighbors() {
    for ch in ALL_17_BIDI_CHARS {
        assert_eq!(
            sanitize_display_text(&format!("Mic{ch}Pro"), 32),
            "MicPro",
            "char {ch:?}"
        );
        assert_eq!(
            sanitize_display_text(&format!("Mic {ch} Pro"), 32),
            "Mic Pro",
            "spaced {ch:?}"
        );
        assert_eq!(sanitize_display_text(&ch.to_string(), 32), "", "solo {ch:?}");
        assert_eq!(
            sanitize_display_text(&format!(" \t{ch}\r\n "), 32),
            "",
            "ws+bidi {ch:?}"
        );
    }

    // Immediate non-Bidi, non-WS, non-control neighbors around each Bidi range stay intact.
    for safe in [
        '\u{061B}', '\u{061D}', '\u{2010}', '\u{2027}', '\u{2061}', '\u{2065}', '\u{206A}',
        '\u{FEFE}', '\u{FFFD}',
    ] {
        assert_eq!(
            sanitize_display_text(&format!("A{safe}B"), 16),
            format!("A{safe}B"),
            "neighbor {safe:?}"
        );
    }
}

#[test]
fn sanitize_handles_all_65_c0_and_c1_controls() {
    for ch in all_65_controls() {
        let out = sanitize_display_text(&format!("DAC{ch}Out"), 32);
        assert_display_invariants(&out, 32);
        match ch {
            '\r' | '\n' | '\t' | '\u{000B}' | '\u{000C}' | '\u{0085}' => {
                assert_eq!(out, "DAC Out", "whitespace control {ch:?}");
            }
            _ => {
                assert_eq!(out, "DACOut", "control {ch:?}");
            }
        }
        assert_eq!(sanitize_display_text(&ch.to_string(), 32), "", "solo {ch:?}");
    }
}

#[test]
fn sanitize_collapses_all_18_non_control_unicode_whitespace_and_ascii_space() {
    for ws in NON_CONTROL_UNICODE_WS_18
        .into_iter()
        .chain(std::iter::once(' '))
    {
        assert_eq!(sanitize_display_text(&ws.to_string(), 32), "", "solo {ws:?}");
        assert_eq!(
            sanitize_display_text(&format!("{ws}A{ws}{ws}B{ws}"), 32),
            "A B",
            "wrapped {ws:?}"
        );
    }

    let nasty = "  USB\r\n\t\u{00A0}\u{202E}Headset\u{2066}\x07\x1b \u{200F}Pro\u{061C}  ";
    assert_eq!(sanitize_display_text(nasty, 64), "USB Headset Pro");

    let all_ws: String = NON_CONTROL_UNICODE_WS_18.into_iter().collect();
    let out = sanitize_display_text(&format!("{all_ws}Alpha{all_ws}Beta{all_ws}"), 64);
    assert_eq!(out, "Alpha Beta");
    assert_display_invariants(&out, 64);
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

    // `max_chars == 2..=4` right around word boundaries.
    assert_eq!(sanitize_display_text("ab cd", 2), "a…");
    assert_eq!(sanitize_display_text("ab cd", 3), "ab…");
    assert_eq!(sanitize_display_text("ab cd", 4), "ab…");
    assert_eq!(sanitize_display_text("ab cd", 5), "ab cd");

    // `usize::MAX` ceiling must not overflow `saturating_mul(4)` or OOM.
    assert_eq!(sanitize_display_text("DAC\u{202E}Pro", usize::MAX), "DACPro");

    // Multi-byte CJK, 4-byte emoji, and combining marks stay valid UTF-8 scalars.
    assert_eq!(sanitize_display_text("🎧", 1), "🎧");
    assert_eq!(sanitize_display_text("🎧a", 1), "…");
    assert_eq!(sanitize_display_text("🎧é声", 3), "🎧é声");
    assert_eq!(sanitize_display_text("🎧é声a", 3), "🎧é…");
    assert_eq!(sanitize_display_text("e\u{0301}x", 2), "e…");
    assert_eq!(sanitize_display_text("e\u{0301}x", 3), "e\u{0301}x");
    assert_eq!(sanitize_display_text("内置立体声扬声器", 4), "内置立…");
    assert_eq!(sanitize_display_text("内置立体", 4), "内置立体");

    // Dropped leading/trailing control/Bidi/space runs must not trigger spurious ellipsis.
    let noise = "\u{202E}\u{200B}\x07\u{3000} ".repeat(40);
    assert_eq!(sanitize_display_text(&format!("{noise}Alpha{noise}"), 5), "Alpha");
    assert_eq!(sanitize_display_text("Alpha\u{200B}Z", 5), "Alph…");

    // Exact DEVICE_DISPLAY_MAX_CHARS boundary with trailing space immediately before ellipsis.
    let ascii_exact = "x".repeat(DEVICE_DISPLAY_MAX_CHARS);
    assert_eq!(
        sanitize_display_text(&ascii_exact, DEVICE_DISPLAY_MAX_CHARS),
        ascii_exact
    );
    let spaced_over = format!("{} ZZ", "x".repeat(DEVICE_DISPLAY_MAX_CHARS - 2));
    let spaced_trunc = sanitize_display_text(&spaced_over, DEVICE_DISPLAY_MAX_CHARS);
    assert_eq!(spaced_trunc.chars().count(), DEVICE_DISPLAY_MAX_CHARS - 1);
    assert!(!spaced_trunc.ends_with(" …"));
    assert!(spaced_trunc.ends_with('…'));

    let cjk_over = "声".repeat(DEVICE_DISPLAY_MAX_CHARS + 5);
    let cjk_trunc = sanitize_display_text(&cjk_over, DEVICE_DISPLAY_MAX_CHARS);
    assert_eq!(cjk_trunc.chars().count(), DEVICE_DISPLAY_MAX_CHARS);
    assert!(cjk_trunc.ends_with('…'));
}

#[test]
fn sanitize_satisfies_invariants_and_idempotence_across_caps() {
    let raw = "  \u{202E}one   two\r\n\tthree\u{200B}\u{2007}\u{2028}   四五六   🎧🎤  ";
    for cap in (0..=40).chain(std::iter::once(DEVICE_DISPLAY_MAX_CHARS)) {
        let once = sanitize_display_text(raw, cap);
        assert_display_invariants(&once, cap);
        let twice = sanitize_display_text(&once, cap);
        assert_eq!(twice, once, "not idempotent at cap {cap}");
    }
}

#[test]
fn format_device_display_name_handles_fallbacks_saturation_and_single_language() {
    let mut all_invisible = String::new();
    all_invisible.extend(all_65_controls());
    all_invisible.extend(ALL_17_BIDI_CHARS);
    all_invisible.extend(NON_CONTROL_UNICODE_WS_18);
    all_invisible.push(' ');

    let empty_inputs = ["", "   \r\n\t\u{00A0}", all_invisible.as_str()];
    for raw in empty_inputs {
        for idx in [0_usize, 1, 9, usize::MAX - 1, usize::MAX] {
            for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
                let d_loc = to_design_locale(loc);
                let out_lbl = format_device_display_name(raw, false, idx, loc);
                let in_lbl = format_device_display_name(raw, true, idx, loc);
                assert_display_invariants(&out_lbl, DEVICE_DISPLAY_MAX_CHARS);
                assert_display_invariants(&in_lbl, DEVICE_DISPLAY_MAX_CHARS);
                assert_eq!(
                    niridesk_design::validate_single_language_copy(d_loc, &out_lbl),
                    Ok(())
                );
                assert_eq!(
                    niridesk_design::validate_single_language_copy(d_loc, &in_lbl),
                    Ok(())
                );
                let expected_num = format!("#{}", idx.saturating_add(1));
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
        format_device_display_name("", false, usize::MAX, UiLocale::EnUs),
        format!("Audio Output #{}", usize::MAX)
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

    // Mixed CJK + Bidi + control descriptions clean cleanly without leaking spoofing marks.
    let mixed = "内置\u{202E}扬声器\x07\u{0085}Stereo\u{FEFF}";
    assert_eq!(
        format_device_display_name(mixed, false, 0, UiLocale::ZhCn),
        "内置扬声器 Stereo"
    );
    assert_eq!(
        format_device_display_name("\u{000B}\u{000C}\u{0085}", true, 1, UiLocale::ZhCn),
        "音频输入 #2"
    );
    assert_eq!(
        format_device_display_name("\u{000B}\u{000C}\u{0085}", true, 1, UiLocale::EnUs),
        "Audio Input #2"
    );

    // Long Bidi/noise prefix must not prevent visible name from fitting inside DEVICE_DISPLAY_MAX_CHARS.
    let noisy_prefix = "\u{202E}\u{200B}\x07".repeat(80);
    assert_eq!(
        format_device_display_name(&format!("{noisy_prefix}Line Out"), false, 0, UiLocale::EnUs),
        "Line Out"
    );
}

#[test]
fn canonical_unicode_tables_are_complete_and_disjoint() {
    let mut bidi_sorted = ALL_17_BIDI_CHARS;
    bidi_sorted.sort_unstable();
    for pair in bidi_sorted.windows(2) {
        assert_ne!(pair[0], pair[1], "duplicate bidi char {:?}", pair[0]);
    }
    for ch in ALL_17_BIDI_CHARS {
        assert!(!ch.is_ascii() && !ch.is_control(), "bad bidi char {ch:?}");
    }

    let mut ws_sorted = NON_CONTROL_UNICODE_WS_18;
    ws_sorted.sort_unstable();
    for pair in ws_sorted.windows(2) {
        assert_ne!(pair[0], pair[1], "duplicate ws char {:?}", pair[0]);
    }
    for ch in NON_CONTROL_UNICODE_WS_18 {
        assert!(
            !ch.is_ascii() && ch.is_whitespace() && !ch.is_control(),
            "bad unicode ws char {ch:?}"
        );
    }

    let controls = all_65_controls();
    for ch in &controls {
        assert!(ch.is_control(), "expected control char {ch:?}");
        assert!(!ALL_17_BIDI_CHARS.contains(ch));
        assert!(!NON_CONTROL_UNICODE_WS_18.contains(ch));
    }
}

#[test]
fn sanitize_display_text_matches_shared_sanitize_single_line() {
    // NOTE: `routing_card::sanitize::sanitize_display_text` currently duplicates
    // `domains::sanitize::sanitize_single_line` instead of delegating directly.
    // Guard equivalence across every canonical control, Bidi, whitespace, and cap boundary.
    let mut corpus = String::from("  USB\r\n");
    corpus.extend(ALL_17_BIDI_CHARS);
    corpus.push_str("Mic");
    corpus.extend(NON_CONTROL_UNICODE_WS_18);
    corpus.push_str("Pro");
    corpus.extend(all_65_controls());
    corpus.push_str("🎧声  ");

    let samples = [
        "",
        "   ",
        " a b ",
        " \u{0085} \u{2028} a ",
        "ab ",
        "a\u{00AD}b",
        corpus.as_str(),
    ];
    for sample in samples {
        for cap in [0, 1, 2, 3, 5, 12, 32, DEVICE_DISPLAY_MAX_CHARS] {
            let local = sanitize_display_text(sample, cap);
            let shared = sanitize_single_line(sample, cap);
            assert_eq!(local, shared, "mismatch at cap={cap} sample={sample:?}");
            assert_display_invariants(&local, cap);
        }
    }
}
