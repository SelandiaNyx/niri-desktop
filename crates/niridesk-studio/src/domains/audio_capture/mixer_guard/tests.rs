//! Pure offline unit tests for `mixer_guard/`:
//! - Layout constants and formatters (`format_stream_count`, `format_quantum_short_label`,
//!   `format_quantum_caption`, `format_quantum_choice_label`, `format_audio_guard_badge`,
//!   `format_audio_guard_hw_summary`).
//! - Edge cases: zero/max sample rates, zero/max quantums, underbuffered 96 kHz threshold boundaries,
//!   multiple USB sinks, and `xrun_errors = u64::MAX`.
//! - Canonical display sanitization via `quantum_card::sanitize_audio_display_text` (all 17
//!   Bidi/invisible chars, C0/DEL/C1 controls, Unicode whitespace collapsing including VT/FF/NEL,
//!   scalar-bounded `'…'` truncation, and raw HW summary sanitization contract).
//! - Strict single-language copy purity via `niridesk_design::validate_single_language_copy`.
//!
//! - **Owns**: Module-level pure Rust regression tests for `mixer_guard/`.
//! - **Does NOT own**: GTK widget realization or live PipeWire daemon calls. Zero hardcoded host
//!   paths, zero `env::set_var`, zero GTK display dependency.

use std::path::PathBuf;

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::{AudioGuardStatus, UsbAudioSinkGuardInfo};

use super::formatters::{
    ROUTE_DROPDOWN_MAX_CHARS, STREAM_SLIDER_WIDTH, format_audio_guard_badge,
    format_audio_guard_hw_summary, format_quantum_caption, format_quantum_choice_label,
    format_quantum_short_label, format_stream_count, playback_count,
};
use super::quantum_card::{AUDIO_DISPLAY_MAX_CHARS, sanitize_audio_display_text};
use crate::domains::BadgeKind;

type GuardBadge = (BadgeKind, &'static str);
type HwSummary = Option<String>;
type QuantumRateCase = (u32, u32);

/// Canonical 17 Unicode Bidi, zero-width, word-joiner, and BOM invisible format characters.
const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// Mirror of `AUDIO_HW_SUMMARY_MAX_CHARS` from `quantum_card.rs`.
const HW_SUMMARY_MAX_CHARS: usize = 240;

fn assert_single_lang(loc: UiLocale, text: &str) {
    assert_eq!(
        validate_single_language_copy(loc, text),
        Ok(()),
        "single-language copy violation ({loc:?}): {text:?}"
    );
}

fn make_guard_status(
    wp_installed: bool,
    pulse_installed: bool,
    usb_sinks: Vec<UsbAudioSinkGuardInfo>,
) -> AudioGuardStatus {
    let total_usb_xruns = usb_sinks
        .iter()
        .try_fold(0_u64, |acc, s| Some(acc.saturating_add(s.xrun_errors?)));
    AudioGuardStatus {
        wireplumber_guard_installed: wp_installed,
        pulse_wine_guard_installed: pulse_installed,
        wireplumber_conf_path: PathBuf::from(
            "wireplumber/wireplumber.conf.d/51-niridesk-usb-audio-guard.conf",
        ),
        pipewire_pulse_conf_path: PathBuf::from(
            "pipewire/pipewire-pulse.conf.d/51-niridesk-wine-audio.conf",
        ),
        high_rate_usb_sinks: usb_sinks,
        total_usb_xruns,
    }
}

fn make_usb_sink(
    name: &str,
    rate_hz: u32,
    current_headroom: u32,
    xrun_errors: u64,
) -> UsbAudioSinkGuardInfo {
    UsbAudioSinkGuardInfo {
        node_name: "alsa_output.usb-Test-00.analog-stereo".into(),
        display_name: name.into(),
        hardware_rate_hz: rate_hz,
        current_headroom,
        current_period_size: current_headroom.min(1024),
        recommended_headroom: 2048,
        recommended_period_size: 1024,
        xrun_errors: Some(xrun_errors),
    }
}

#[test]
fn layout_constants_and_stream_count_formatting_bounds() {
    const {
        assert!(STREAM_SLIDER_WIDTH >= 120);
        assert!(ROUTE_DROPDOWN_MAX_CHARS >= 12);
        assert!(AUDIO_DISPLAY_MAX_CHARS == 128);
        assert!(HW_SUMMARY_MAX_CHARS >= AUDIO_DISPLAY_MAX_CHARS);
        assert!(ALL_17_BIDI_CHARS.len() == 17);
    }

    // Covers zero, singular EN ("1 playback stream"), plural counts, and `usize::MAX` without overflow.
    let cases = [
        (0_usize, "0 个播放流", "0 playback streams"),
        (1, "1 个播放流", "1 playback stream"),
        (3, "3 个播放流", "3 playback streams"),
        (1000, "1000 个播放流", "1000 playback streams"),
    ];
    for locale in [UiLocale::EnUs, UiLocale::ZhCn] {
        assert_eq!(format_stream_count(&Default::default(), locale), "—");
    }
    for (count, zh, en) in cases {
        let out_zh = playback_count(count, UiLocale::ZhCn);
        let out_en = playback_count(count, UiLocale::EnUs);
        assert_eq!(out_zh, zh);
        assert_eq!(out_en, en);
        assert_single_lang(UiLocale::ZhCn, &out_zh);
        assert_single_lang(UiLocale::EnUs, &out_en);
    }

    let max_zh = playback_count(usize::MAX, UiLocale::ZhCn);
    let max_en = playback_count(usize::MAX, UiLocale::EnUs);
    assert!(max_zh.starts_with(&usize::MAX.to_string()));
    assert!(max_en.starts_with(&usize::MAX.to_string()));
    assert_single_lang(UiLocale::ZhCn, &max_zh);
    assert_single_lang(UiLocale::EnUs, &max_en);
}

#[test]
fn quantum_short_labels_cover_presets_and_custom_boundaries() {
    assert_eq!(format_quantum_short_label(None, UiLocale::ZhCn), "自动");
    assert_eq!(format_quantum_short_label(None, UiLocale::EnUs), "Auto");
    assert_single_lang(
        UiLocale::ZhCn,
        format_quantum_short_label(None, UiLocale::ZhCn),
    );
    assert_single_lang(
        UiLocale::EnUs,
        format_quantum_short_label(None, UiLocale::EnUs),
    );

    for (q, expected) in [(256, "256"), (512, "512"), (1024, "1024")] {
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let lbl = format_quantum_short_label(Some(q), loc);
            assert_eq!(lbl, expected);
            assert_single_lang(loc, lbl);
        }
    }

    // Any value outside the 3 built-in presets maps to the localized Custom label.
    for custom in [0_u32, 1, 64, 128, 255, 257, 511, 1025, 2048, u32::MAX] {
        let zh = format_quantum_short_label(Some(custom), UiLocale::ZhCn);
        let en = format_quantum_short_label(Some(custom), UiLocale::EnUs);
        assert_eq!(zh, "自定义", "unexpected ZH short label for {custom}");
        assert_eq!(en, "Custom", "unexpected EN short label for {custom}");
        assert_single_lang(UiLocale::ZhCn, zh);
        assert_single_lang(UiLocale::EnUs, en);
    }
}

#[test]
fn quantum_caption_handles_standard_and_extreme_clock_pairs() {
    assert_eq!(
        format_quantum_caption(256, 48_000, UiLocale::ZhCn),
        "256 帧 · 48000 Hz · 每周期约 5.3ms"
    );
    assert_eq!(
        format_quantum_caption(512, 48_000, UiLocale::ZhCn),
        "512 帧 · 48000 Hz · 每周期约 10.7ms"
    );
    assert_eq!(
        format_quantum_caption(1024, 48_000, UiLocale::EnUs),
        "1024 frames · 48000 Hz · 21.3ms per buffer"
    );
    assert_eq!(
        format_quantum_caption(512, 96_000, UiLocale::EnUs),
        "512 frames · 96000 Hz · 5.3ms per buffer"
    );
    assert_eq!(
        format_quantum_caption(1024, 192_000, UiLocale::ZhCn),
        "1024 帧 · 192000 Hz · 每周期约 5.3ms"
    );
    assert_eq!(
        format_quantum_caption(1024, 384_000, UiLocale::EnUs),
        "1024 frames · 384000 Hz · 2.7ms per buffer"
    );

    // Zero/extreme boundaries must never divide by zero, panic, or emit NaN/inf.
    let extreme_pairs: [QuantumRateCase; 7] = [
        (0, 48_000),
        (256, 0),
        (0, 0),
        (1, 1),
        (512, u32::MAX),
        (u32::MAX, 48_000),
        (u32::MAX, 0),
    ];
    for (q, rate) in extreme_pairs {
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let cap = format_quantum_caption(q, rate, loc);
            assert!(
                !cap.contains("NaN"),
                "NaN in caption for ({q}, {rate}): {cap}"
            );
            assert!(
                !cap.contains("inf"),
                "inf in caption for ({q}, {rate}): {cap}"
            );
            if q == 0 || rate == 0 {
                assert!(!cap.contains("ms"));
            } else {
                assert!(cap.contains(&q.to_string()));
                assert!(cap.contains(&rate.to_string()));
            }
            assert_single_lang(loc, &cap);
        }
    }
    assert!(format_quantum_caption(256, 0, UiLocale::EnUs).contains("unavailable"));
    assert!(format_quantum_caption(0, 0, UiLocale::ZhCn).contains("不可用"));
    assert!(format_quantum_caption(512, u32::MAX, UiLocale::EnUs).contains("0.0ms"));
}

#[test]
fn quantum_choice_labels_cover_presets_wildcards_and_single_language_purity() {
    // Automatic ignores sample rate completely, including 0 and u32::MAX.
    for rate in [0_u32, 44_100, 48_000, u32::MAX] {
        assert_eq!(
            format_quantum_choice_label(None, rate, UiLocale::ZhCn),
            "自动适应"
        );
        assert_eq!(
            format_quantum_choice_label(None, rate, UiLocale::EnUs),
            "Automatic"
        );
        assert_single_lang(
            UiLocale::ZhCn,
            &format_quantum_choice_label(None, rate, UiLocale::ZhCn),
        );
        assert_single_lang(
            UiLocale::EnUs,
            &format_quantum_choice_label(None, rate, UiLocale::EnUs),
        );
    }

    assert_eq!(
        format_quantum_choice_label(Some(256), 48_000, UiLocale::ZhCn),
        "256 帧 · 每周期约 5.3ms"
    );
    assert_eq!(
        format_quantum_choice_label(Some(256), 48_000, UiLocale::EnUs),
        "256 frames · 5.3ms per buffer"
    );
    assert_eq!(
        format_quantum_choice_label(Some(512), 48_000, UiLocale::ZhCn),
        "512 帧 · 每周期约 10.7ms"
    );
    assert_eq!(
        format_quantum_choice_label(Some(512), 48_000, UiLocale::EnUs),
        "512 frames · 10.7ms per buffer"
    );
    assert_eq!(
        format_quantum_choice_label(Some(1024), 48_000, UiLocale::ZhCn),
        "1024 帧 · 每周期约 21.3ms"
    );
    assert_eq!(
        format_quantum_choice_label(Some(1024), 48_000, UiLocale::EnUs),
        "1024 frames · 21.3ms per buffer"
    );

    // A custom size has the same duration calculation as a preset.
    for (q, rate, exp_ms) in [
        (64_u32, 48_000_u32, "1.3"),
        (128, 48_000, "2.7"),
        (384, 48_000, "8.0"),
        (768, 48_000, "16.0"),
        (2048, 96_000, "21.3"),
    ] {
        let zh = format_quantum_choice_label(Some(q), rate, UiLocale::ZhCn);
        let en = format_quantum_choice_label(Some(q), rate, UiLocale::EnUs);
        assert_eq!(zh, format!("{q} 帧 · 每周期约 {exp_ms}ms"));
        assert_eq!(en, format!("{q} frames · {exp_ms}ms per buffer"));
        assert_single_lang(UiLocale::ZhCn, &zh);
        assert_single_lang(UiLocale::EnUs, &en);
    }

    for (q, rate) in [
        (0, 48_000),
        (2048, 96_000),
        (256, 0),
        (u32::MAX, 0),
        (u32::MAX, u32::MAX),
    ] {
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let lbl = format_quantum_choice_label(Some(q), rate, loc);
            assert!(!lbl.contains("NaN") && !lbl.contains("inf"));
            assert_single_lang(loc, &lbl);
        }
    }
}

#[test]
fn audio_guard_badge_covers_precedence_and_96khz_8ms_threshold_boundaries() {
    // 1) A saved rule is not proof of the runtime state of an absent sink.
    for (wp, pulse, exp_kind, exp_zh, exp_en) in [
        (
            false,
            false,
            BadgeKind::Neutral,
            "未检测到设备",
            "No device detected",
        ),
        (
            true,
            false,
            BadgeKind::Neutral,
            "未检测到设备",
            "No device detected",
        ),
        (
            false,
            true,
            BadgeKind::Neutral,
            "未检测到设备",
            "No device detected",
        ),
        (
            true,
            true,
            BadgeKind::Neutral,
            "未检测到设备",
            "No device detected",
        ),
    ] {
        let st = make_guard_status(wp, pulse, vec![]);
        for (loc, exp_txt) in [(UiLocale::ZhCn, exp_zh), (UiLocale::EnUs, exp_en)] {
            let (kind, txt): GuardBadge = format_audio_guard_badge(&st, loc);
            assert_eq!(kind, exp_kind, "wp={wp} pulse={pulse} loc={loc:?}");
            assert_eq!(txt, exp_txt);
            assert_single_lang(loc, txt);
        }
    }

    // 2) Exact hardware_rate_hz & 8.0 ms cushion boundary matrix.
    let sink_cases = [
        // Below 96 kHz threshold -> never triggers Warn even with tiny headroom.
        ("48k low", 48_000, 64, false),
        ("95999 low", 95_999, 64, false),
        // Exactly 96 kHz & 768 samples = exactly 8.0 ms -> strict `< 8.0`, so NOT Warn.
        ("96k exact 8ms", 96_000, 768, false),
        // Exactly 96 kHz & 767 samples = 7.9896 ms < 8.0 ms -> Warn!
        ("96k just below 8ms", 96_000, 767, true),
        // Healthy 192 kHz (2048 samples = 10.67 ms) -> NOT Warn.
        ("192k healthy", 192_000, 2048, false),
        // Underbuffered 192 kHz (512 samples = 2.67 ms) -> Warn.
        ("192k underbuf", 192_000, 512, true),
        // Zero sample rate (< 96 kHz) -> NOT Warn, never divides by zero.
        ("0Hz zero", 0, 0, false),
    ];

    for (label, rate, headroom, expect_warn) in sink_cases {
        // Even with BOTH guards enabled, an underbuffered >= 96 kHz sink takes Warn precedence.
        for (wp, pulse) in [(false, false), (true, true)] {
            let st = make_guard_status(wp, pulse, vec![make_usb_sink(label, rate, headroom, 5)]);
            let exp_kind = if expect_warn {
                BadgeKind::Warn
            } else {
                BadgeKind::Ok
            };
            for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
                let (kind, txt): GuardBadge = format_audio_guard_badge(&st, loc);
                assert_eq!(
                    kind, exp_kind,
                    "sink={label} wp={wp} pulse={pulse} loc={loc:?}"
                );
                assert_single_lang(loc, txt);
            }
        }
    }
}

#[test]
fn audio_guard_hw_summary_covers_empty_multi_sink_and_extreme_values() {
    let empty = make_guard_status(false, false, vec![]);
    let zh_empty: HwSummary = format_audio_guard_hw_summary(&empty, UiLocale::ZhCn);
    let en_empty: HwSummary = format_audio_guard_hw_summary(&empty, UiLocale::EnUs);
    assert_eq!(zh_empty, None);
    assert_eq!(en_empty, None);

    let single = make_guard_status(true, true, vec![make_usb_sink("DAC-A", 192_000, 512, 10)]);
    assert_eq!(
        format_audio_guard_hw_summary(&single, UiLocale::ZhCn),
        Some("DAC-A (192 kHz · 余量 2.7 ms · 断流 10)".into())
    );
    assert_eq!(
        format_audio_guard_hw_summary(&single, UiLocale::EnUs),
        Some("DAC-A (192 kHz · headroom 2.7 ms · ERR 10)".into())
    );

    let mut unknown = make_usb_sink("DAC-A", 192_000, 512, 0);
    unknown.xrun_errors = None;
    let missing = make_guard_status(false, false, vec![unknown]);
    for (loc, hint) in [
        (UiLocale::ZhCn, "断流 未知"),
        (UiLocale::EnUs, "ERR unknown"),
    ] {
        assert!(
            format_audio_guard_hw_summary(&missing, loc)
                .unwrap()
                .contains(hint)
        );
    }

    // Multi-sink summary joins entries with " · " and handles extreme rate/headroom/xrun counts.
    let multi = make_guard_status(
        false,
        false,
        vec![
            make_usb_sink("ZeroDAC", 0, 0, 0),
            make_usb_sink("HiRes", 176_400, 1024, 42),
            make_usb_sink("MaxDAC", u32::MAX, u32::MAX, u64::MAX),
        ],
    );
    assert_eq!(multi.total_usb_xruns, Some(u64::MAX));
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let raw = format_audio_guard_hw_summary(&multi, loc).expect("expected multi-sink summary");
        let segments: Vec<&str> = raw.split(" · ").collect();
        // 3 sinks × 3 subfields per sink = 9 " · "-separated segments.
        assert_eq!(segments.len(), 9, "unexpected segment layout: {raw:?}");
        assert!(raw.contains("0 kHz"));
        assert!(raw.contains("176.4 kHz"));
        assert!(raw.contains("4294967.3 kHz"));
        assert!(raw.contains(&u64::MAX.to_string()));
        assert!(!raw.contains("NaN") && !raw.contains("inf"));
    }

    // Verify raw formatter passes display_name through verbatim while quantum_card's sanitizer
    // cleans hostile characters before presenting the summary to GTK.
    let hostile_name = format!(
        "USB\u{202E}\r\n\t\u{000B}\u{000C}\u{0085}\u{00A0}\u{3000}DAC\x00\x07\x1b\x7f\u{009B}{}",
        ALL_17_BIDI_CHARS.iter().collect::<String>()
    );
    let hostile_st = make_guard_status(
        false,
        false,
        vec![make_usb_sink(&hostile_name, 192_000, 512, 3)],
    );
    let raw_summary = format_audio_guard_hw_summary(&hostile_st, UiLocale::EnUs)
        .expect("expected summary for hostile sink");
    assert!(raw_summary.contains('\u{202E}'));
    let safe_summary = sanitize_audio_display_text(&raw_summary, HW_SUMMARY_MAX_CHARS);
    assert_eq!(safe_summary, "USB DAC (192 kHz · headroom 2.7 ms · ERR 3)");
    assert!(!safe_summary.contains(['\r', '\n', '\t', '\x00', '\x07', '\x1b', '\x7f', '\u{202E}']));
}

#[test]
fn sanitize_audio_display_text_strips_17_bidi_c0_c1_unicode_ws_and_truncates() {
    const {
        assert!(AUDIO_DISPLAY_MAX_CHARS == 128);
        assert!(HW_SUMMARY_MAX_CHARS == 240);
    }

    assert_eq!(sanitize_audio_display_text("", 32), "");
    assert_eq!(sanitize_audio_display_text("stream", 0), "");

    for ch in ALL_17_BIDI_CHARS {
        let input = format!("A{ch}B");
        assert_eq!(
            sanitize_audio_display_text(&input, 16),
            "AB",
            "invisible char {ch:?} was not stripped"
        );
    }

    // Both `echo_cancel::sanitize_canonical_text` and `mixer_guard` reuse the canonical
    // `niridesk_sys::text_sanitize::sanitize_single_line`, so VT/FF/NEL collapse to spaces too.
    assert_eq!(
        sanitize_audio_display_text(
            "a\rb\nc\td\u{000B}e\u{000C}f\u{0085}g\u{00A0}h\u{3000}i",
            64
        ),
        "a b c d e f g h i"
    );

    // Strip all C0 controls (except whitespace \t..\r), DEL, C1 (except NEL), and all 17 Bidi chars.
    let mut noise = String::new();
    for ch in ALL_17_BIDI_CHARS {
        noise.push(ch);
    }
    for code in 0x00_u32..=0x1F {
        if !matches!(code, 0x09..=0x0D)
            && let Some(c) = char::from_u32(code)
        {
            noise.push(c);
        }
    }
    noise.push('\u{007F}');
    for code in 0x80_u32..=0x9F {
        if code != 0x85
            && let Some(c) = char::from_u32(code)
        {
            noise.push(c);
        }
    }
    assert_eq!(sanitize_audio_display_text(&noise, 64), "");
    assert_eq!(
        sanitize_audio_display_text(&format!("  {noise}Firefox{noise}\u{0085}Audio  "), 64),
        "Firefox Audio"
    );

    // Scalar truncation boundaries, multi-byte CJK/emoji, trailing-space trimming, and idempotence.
    assert_eq!(sanitize_audio_display_text("a", 1), "a");
    assert_eq!(sanitize_audio_display_text("ab", 1), "…");
    assert_eq!(sanitize_audio_display_text("alpha beta", 7), "alpha…");
    assert_eq!(sanitize_audio_display_text("alpha beta", 6), "alpha…");
    assert_eq!(sanitize_audio_display_text("音频混音器测试", 4), "音频混…");
    assert_eq!(sanitize_audio_display_text("🎵🎶🎧🎤", 3), "🎵🎶…");
    assert_eq!(
        sanitize_audio_display_text("word \r\n\u{0085}\u{00A0} next", 6),
        "word…"
    );

    let long_stream = "s".repeat(HW_SUMMARY_MAX_CHARS + 50);
    for limit in [AUDIO_DISPLAY_MAX_CHARS, HW_SUMMARY_MAX_CHARS] {
        let out = sanitize_audio_display_text(&long_stream, limit);
        assert_eq!(out.chars().count(), limit);
        assert!(out.ends_with('…'));
        assert_eq!(sanitize_audio_display_text(&out, limit), out);
    }
}

#[test]
fn audio_guard_badge_multi_sink_warn_precedence_is_order_independent() {
    let healthy = make_usb_sink("Healthy 192k", 192_000, 2048, 0);
    let underbuf = make_usb_sink("Underbuf 96k", 96_000, 512, 1);

    for sinks in [
        vec![healthy.clone(), underbuf.clone()],
        vec![underbuf, healthy],
    ] {
        for (wp, pulse) in [(false, false), (true, false), (false, true), (true, true)] {
            let st = make_guard_status(wp, pulse, sinks.clone());
            for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
                let (kind, txt): GuardBadge = format_audio_guard_badge(&st, loc);
                assert_eq!(
                    kind,
                    BadgeKind::Warn,
                    "underbuffered sink must win regardless of ordering (wp={wp}, pulse={pulse})"
                );
                assert_single_lang(loc, txt);
            }
        }
    }
}

#[test]
fn quantum_formatters_handle_44100hz_cd_and_88200hz_rates_cleanly() {
    for (q, rate, exp_ms) in [
        (256_u32, 44_100_u32, "5.8"),
        (512, 44_100, "11.6"),
        (1024, 44_100, "23.2"),
        (512, 88_200, "5.8"),
    ] {
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let cap = format_quantum_caption(q, rate, loc);
            let choice = format_quantum_choice_label(Some(q), rate, loc);
            assert!(cap.contains(&format!("{exp_ms}ms")), "cap={cap:?}");
            assert!(choice.contains(&format!("{exp_ms}ms")), "choice={choice:?}");
            assert_eq!(cap, cap.trim());
            assert_eq!(choice, choice.trim());
            assert!(!cap.contains("  ") && !choice.contains("  "));
            assert_single_lang(loc, &cap);
            assert_single_lang(loc, &choice);
        }
    }
}

#[test]
fn sanitize_audio_display_text_idempotence_sweep_and_zwj_rtl_edges() {
    let hostile = "  \u{202E}声卡\r\n\u{0085}\x00👨\u{200D}💻\tUSB\u{2066}\u{3000}DAC  ";
    for cap in 0..=20 {
        let out = sanitize_audio_display_text(hostile, cap);
        assert!(out.chars().count() <= cap, "exceeded cap={cap}: {out:?}");
        assert!(!out.starts_with(' ') && !out.ends_with(' '));
        assert!(!out.contains("  "));
        assert!(!out.contains(['\r', '\n', '\t', '\x00', '\u{200D}', '\u{202E}', '\u{2066}']));
        assert_eq!(
            sanitize_audio_display_text(&out, cap),
            out,
            "not idempotent at cap={cap}"
        );
    }

    // Combining marks and RTL Arabic/Hebrew letters survive when non-invisible.
    assert_eq!(
        sanitize_audio_display_text("Cafe\u{0301} שלום", 32),
        "Cafe\u{0301} שלום"
    );
    // Multi-byte CJK/emoji at cap=1 and cap=2 never split UTF-8 code points.
    assert_eq!(sanitize_audio_display_text("🎧音频", 1), "…");
    assert_eq!(sanitize_audio_display_text("🎧音频", 2), "🎧…");
    assert_eq!(sanitize_audio_display_text("🎧", 1), "🎧");
}
