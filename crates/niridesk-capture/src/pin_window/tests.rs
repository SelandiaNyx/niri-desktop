//! Unit tests for Pin-to-Screen state clamping, numeric parsers, prgname, concurrency guard,
//! ANSI/Bidi/control/whitespace sanitization, and strict single-language copy compliance.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use niridesk_design::{UiLocale, validate_single_language_copy};

use crate::cli::PinArgs;
use crate::sanitize::{BIDI_ALL_17, is_bidi_or_invisible_format};

use super::state::{
    MAX_PIN_BADGE_CHARS, MAX_PIN_TITLE_NAME_CHARS, pin_window_title, sanitize_pin_text,
};
use super::{
    CAPTURE_PRGNAME, PIN_MIN_WINDOW_PX, PIN_OPACITY_MAX, PIN_OPACITY_MIN, PIN_OPACITY_STEP,
    PIN_SCALE_MAX, PIN_SCALE_MIN, PIN_SCALE_STEP, PinViewState, ScanInFlightGuard,
    clamp_pin_opacity, clamp_pin_scale, collect_pin_ui_copy, ensure_capture_prgname,
    parse_opacity_milli, parse_scale_milli,
};

type ClampFn = fn(f64) -> f64;
type ParseMilliFn = fn(&str) -> Result<u16, crate::error::CaptureError>;

const UNICODE_WHITESPACE_ALL: [char; 16] = [
    ' ', '\t', '\n', '\r', '\u{000B}', '\u{000C}', '\u{0085}', '\u{00A0}', '\u{1680}',
    '\u{2000}', '\u{2003}', '\u{2028}', '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
];

fn all_65_c0_del_c1() -> Vec<char> {
    (0x00u32..=0x1F)
        .chain(std::iter::once(0x7F))
        .chain(0x80u32..=0x9F)
        .filter_map(char::from_u32)
        .collect()
}

#[test]
fn compile_time_constants_and_invariants_hold() {
    const {
        assert!(!CAPTURE_PRGNAME.is_empty());
        assert!(PIN_OPACITY_MIN == 0.25);
        assert!(PIN_OPACITY_MAX == 1.00);
        assert!(PIN_OPACITY_STEP == 0.05);
        assert!(PIN_OPACITY_MIN < PIN_OPACITY_MAX);
        assert!(PIN_SCALE_MIN == 0.25);
        assert!(PIN_SCALE_MAX == 4.00);
        assert!(PIN_SCALE_STEP == 0.10);
        assert!(PIN_SCALE_MIN < PIN_SCALE_MAX);
        assert!(PIN_MIN_WINDOW_PX == 96);
        assert!(MAX_PIN_TITLE_NAME_CHARS == 128);
        assert!(MAX_PIN_BADGE_CHARS == 160);
    }
}

#[test]
fn opacity_and_scale_clamping_matrix_handles_bounds_and_non_finite() {
    let opacity_cases: &[(f64, f64)] = &[
        (-1e308, PIN_OPACITY_MIN),
        (-5.0, PIN_OPACITY_MIN),
        (-0.0, PIN_OPACITY_MIN),
        (0.0, PIN_OPACITY_MIN),
        (0.2499, PIN_OPACITY_MIN),
        (0.25, 0.25),
        (0.625, 0.625),
        (1.0, 1.0),
        (1.0001, PIN_OPACITY_MAX),
        (2.5, PIN_OPACITY_MAX),
        (f64::NAN, PIN_OPACITY_MAX),
        (-f64::NAN, PIN_OPACITY_MAX),
        (f64::INFINITY, PIN_OPACITY_MAX),
        (f64::NEG_INFINITY, PIN_OPACITY_MAX),
        (f64::MIN_POSITIVE, PIN_OPACITY_MIN),
        (f64::MAX, PIN_OPACITY_MAX),
        (f64::MIN, PIN_OPACITY_MIN),
    ];
    let clamp_opacity: ClampFn = clamp_pin_opacity;
    for &(input, expected) in opacity_cases {
        let got = clamp_opacity(input);
        assert!(got.is_finite());
        assert_eq!(got, expected, "clamp_pin_opacity({input:?})");
    }

    let scale_cases: &[(f64, f64)] = &[
        (-1e308, PIN_SCALE_MIN),
        (-0.0, PIN_SCALE_MIN),
        (0.01, PIN_SCALE_MIN),
        (0.25, 0.25),
        (1.0, 1.0),
        (2.5, 2.5),
        (4.0, 4.0),
        (4.0001, PIN_SCALE_MAX),
        (10.0, PIN_SCALE_MAX),
        (f64::NAN, 1.0),
        (-f64::NAN, 1.0),
        (f64::INFINITY, 1.0),
        (f64::NEG_INFINITY, 1.0),
        (f64::MIN_POSITIVE, PIN_SCALE_MIN),
        (f64::MAX, PIN_SCALE_MAX),
        (f64::MIN, PIN_SCALE_MIN),
    ];
    let clamp_scale: ClampFn = clamp_pin_scale;
    for &(input, expected) in scale_cases {
        let got = clamp_scale(input);
        assert!(got.is_finite());
        assert_eq!(got, expected, "clamp_pin_scale({input:?})");
    }
}

#[test]
fn view_state_stepping_reset_labels_and_from_args_behave_deterministically() {
    let mut st = PinViewState::default();
    assert_eq!(st.opacity, PIN_OPACITY_MAX);
    assert_eq!(st.scale, 1.0);
    assert_eq!(st.opacity_label(), "100%");
    assert_eq!(st.scale_label(), "1.0×");

    for _ in 0..40 {
        st.step_opacity(-1.0);
    }
    assert_eq!(st.opacity, PIN_OPACITY_MIN);
    assert_eq!(st.opacity_label(), "25%");

    for _ in 0..40 {
        st.step_opacity(1.0);
    }
    assert_eq!(st.opacity, PIN_OPACITY_MAX);
    assert_eq!(st.opacity_label(), "100%");

    for _ in 0..50 {
        st.step_scale(1.0);
    }
    assert_eq!(st.scale, PIN_SCALE_MAX);
    assert_eq!(st.scale_label(), "4.0×");

    for _ in 0..50 {
        st.step_scale(-1.0);
    }
    assert_eq!(st.scale, PIN_SCALE_MIN);
    assert_eq!(st.scale_label(), "0.25×");

    st.reset_scale();
    assert_eq!(st.scale, 1.0);
    assert_eq!(st.scale_label(), "1.0×");

    assert_eq!(PinViewState::new(1.0, 1.25).scale_label(), "1.25×");
    assert_eq!(PinViewState::new(1.0, 1.30).scale_label(), "1.3×");
    assert_eq!(PinViewState::new(0.855, 1.0).opacity_label(), "86%");

    let args_default = PinArgs {
        copy_text: true,
        file: PathBuf::from("shot.png"),
        opacity_milli: None,
        scale_milli: None,
        json: false,
    };
    assert_eq!(PinViewState::from_args(&args_default), PinViewState::default());

    let args_clamped = PinArgs {
        copy_text: true,
        file: PathBuf::from("shot.png"),
        opacity_milli: Some(0),
        scale_milli: Some(u16::MAX),
        json: true,
    };
    let clamped = PinViewState::from_args(&args_clamped);
    assert_eq!(clamped.opacity, PIN_OPACITY_MIN);
    assert_eq!(clamped.scale, PIN_SCALE_MAX);
}

#[test]
fn cli_numeric_parsers_handle_valid_percent_bounds_and_malformed_matrix() {
    let opacity_ok: &[(&str, u16)] = &[
        ("0.1", 250),
        ("0.25", 250),
        ("0.75", 750),
        ("+0.5", 500),
        (".5", 500),
        ("1e-1", 250),
        ("1e2", 1000),
        ("-0.0", 250),
        ("80%", 800),
        (" 50 % ", 500),
        ("1.5", 1000),
        ("250%", 1000),
    ];
    let parse_op: ParseMilliFn = parse_opacity_milli;
    for &(raw, expected) in opacity_ok {
        assert_eq!(parse_op(raw).unwrap(), expected, "opacity {raw:?}");
    }

    let scale_ok: &[(&str, u16)] = &[
        ("0.1", 250),
        ("0.25", 250),
        ("1", 1000),
        ("1.5", 1500),
        ("150%", 1500),
        (" 225 % ", 2250),
        ("4.0", 4000),
        ("9.0", 4000),
        ("900%", 4000),
        ("-0.0", 250),
    ];
    let parse_sc: ParseMilliFn = parse_scale_milli;
    for &(raw, expected) in scale_ok {
        assert_eq!(parse_sc(raw).unwrap(), expected, "scale {raw:?}");
    }

    // Exact 64-byte token is allowed; 65-byte token is rejected.
    let exact_64 = format!("0.{}", "5".repeat(62));
    assert_eq!(exact_64.len(), 64);
    assert_eq!(parse_op(&exact_64).unwrap(), 556);
    let over_64 = format!("0.{}", "5".repeat(63));
    assert!(parse_op(&over_64).is_err());
    assert!(parse_sc(&over_64).is_err());

    let malformed = [
        "",
        "   ",
        "\t\r\n",
        "%",
        " % ",
        "50%%",
        "abc",
        "xyz",
        "NaN",
        "NaN%",
        "inf",
        "-inf",
        "infinity",
        "inf%",
        "-inf%",
        "0.5\0",
        "0.5\u{202E}",
    ];
    for raw in malformed {
        assert!(parse_op(raw).is_err(), "opacity should reject {raw:?}");
        assert!(parse_sc(raw).is_err(), "scale should reject {raw:?}");
    }

    // Verify echoed invalid token strips Bidi/CSI/control chars and caps length.
    let hostile = format!("bad{BIDI_ALL_17}\x1b[31m\n\x07{}", "x".repeat(120));
    let op_err = parse_op(&hostile).unwrap_err().to_string();
    let sc_err = parse_sc(&hostile).unwrap_err().to_string();
    for msg in [op_err, sc_err] {
        assert!(!msg.contains('\x1b'));
        assert!(!msg.contains('\n'));
        assert!(!msg.contains('\x07'));
        assert!(!msg.chars().any(is_bidi_or_invisible_format));
        let (_, rest) = msg.split_once('\'').expect("quoted token");
        let echoed = rest.trim_end_matches('\'');
        assert_eq!(echoed.chars().count(), 64);
    }
}

#[test]
fn window_dimensions_clamp_extreme_and_non_finite_inputs() {
    let st = PinViewState::new(0.8, 2.0);
    assert_eq!(st.window_dimensions(320, 200), (640, 400));

    let tiny = PinViewState::new(1.0, 0.25);
    assert_eq!(
        tiny.window_dimensions(80, 40),
        (PIN_MIN_WINDOW_PX, PIN_MIN_WINDOW_PX)
    );
    assert_eq!(
        tiny.window_dimensions(0, -100),
        (PIN_MIN_WINDOW_PX, PIN_MIN_WINDOW_PX)
    );
    assert_eq!(
        tiny.window_dimensions(i32::MIN, i32::MAX),
        (PIN_MIN_WINDOW_PX, 3840)
    );

    let bad = PinViewState {
        opacity: f64::NAN,
        scale: f64::INFINITY,
    };
    assert_eq!(bad.window_dimensions(200, 100), (200, 100));
    assert_eq!(bad.window_dimensions(10_000, 1), (3840, PIN_MIN_WINDOW_PX));
}

#[test]
fn ensure_capture_prgname_sets_exact_niri_rule_id() {
    ensure_capture_prgname();
    assert_eq!(glib::prgname().as_deref(), Some(CAPTURE_PRGNAME));
    ensure_capture_prgname();
    assert_eq!(glib::prgname().as_deref(), Some(CAPTURE_PRGNAME));
}

#[test]
fn scan_in_flight_guard_blocks_overlap_and_releases_on_drop_and_unwind() {
    let guard = ScanInFlightGuard::default();
    assert!(!guard.is_busy());

    let permit = guard.try_acquire().expect("first acquire must succeed");
    assert!(guard.is_busy());
    assert!(guard.try_acquire().is_none());
    let clone = guard.clone();
    assert!(clone.is_busy());
    assert!(clone.try_acquire().is_none());

    drop(permit);
    assert!(!guard.is_busy());

    let panic_res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _p = guard.try_acquire().expect("acquire before panic");
        assert!(guard.is_busy());
        panic!("simulated worker panic");
    }));
    assert!(panic_res.is_err());
    assert!(!guard.is_busy(), "RAII permit must release on unwind");

    let permit2 = guard.try_acquire().expect("re-acquire after unwind");
    assert!(guard.is_busy());
    drop(permit2);
    assert!(!guard.is_busy());
}

#[test]
fn scan_in_flight_guard_allows_exactly_one_concurrent_thread() {
    let guard = ScanInFlightGuard::new();
    let threads = 4_usize;
    let barrier = Arc::new(std::sync::Barrier::new(threads));
    let wins = Arc::new(AtomicUsize::new(0));

    let mut handles = Vec::with_capacity(threads);
    for _ in 0..threads {
        let g = guard.clone();
        let b = Arc::clone(&barrier);
        let w = Arc::clone(&wins);
        handles.push(std::thread::spawn(move || {
            b.wait();
            if let Some(_permit) = g.try_acquire() {
                w.fetch_add(1, Ordering::AcqRel);
                std::thread::sleep(Duration::from_millis(25));
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
    assert_eq!(wins.load(Ordering::Acquire), 1);
    assert!(!guard.is_busy());
}

#[test]
fn sanitize_pin_text_strips_bidi_65_controls_ansi_and_collapses_unicode_whitespace() {
    let controls = all_65_c0_del_c1();
    assert_eq!(controls.len(), 65);
    assert_eq!(BIDI_ALL_17.chars().count(), 17);

    // Every canonical Bidi scalar is stripped without leaving spaces.
    let bidi_only = sanitize_pin_text(BIDI_ALL_17, 64);
    assert_eq!(bidi_only, "");

    // All 65 C0/DEL/C1 controls: whitespace controls separate tokens; others vanish.
    let mut mixed_ctrl = String::from("head");
    for ch in &controls {
        mixed_ctrl.push(*ch);
    }
    mixed_ctrl.push_str("tail");
    assert_eq!(sanitize_pin_text(&mixed_ctrl, 64), "head tail");

    // All 16 Unicode whitespace scalars collapse into a single ASCII space.
    let mut ws_run = String::from("alpha");
    for ws in UNICODE_WHITESPACE_ALL {
        ws_run.push(ws);
    }
    ws_run.push_str("beta");
    assert_eq!(sanitize_pin_text(&ws_run, 64), "alpha beta");

    // ANSI CSI sequences (terminated and unterminated) are removed cleanly.
    assert_eq!(
        sanitize_pin_text("foo\x1b[31;1mbar\x1b[0m baz", 32),
        "foobar baz"
    );
    assert_eq!(sanitize_pin_text("ok\x1b[31;1", 32), "ok");
    // NOTE: standalone ESC not followed by '[' drops only '\x1b', preserving the following char.
    assert_eq!(sanitize_pin_text("a\x1bXb", 32), "aXb");

    // Truncation boundaries never leave trailing spaces.
    assert_eq!(sanitize_pin_text("anything", 0), "");
    assert_eq!(sanitize_pin_text("abcdefghij", 4), "abcd");
    assert_eq!(sanitize_pin_text("a b", 2), "a");
    assert_eq!(sanitize_pin_text("你好世界", 2), "你好");
}

#[test]
fn non_finite_steps_and_pin_window_title_bounds_are_guarded() {
    let mut bad = PinViewState {
        opacity: f64::NAN,
        scale: f64::INFINITY,
    };
    assert_eq!(bad.opacity_label(), "100%");
    assert_eq!(bad.scale_label(), "1.0×");
    assert_eq!(bad.step_opacity(f64::NAN), PIN_OPACITY_MAX);
    assert_eq!(bad.step_scale(f64::NEG_INFINITY), 1.0);

    let mut normal = PinViewState::new(0.6, 1.5);
    assert_eq!(normal.step_opacity(f64::NAN), 0.6);
    assert_eq!(normal.step_opacity(f64::INFINITY), 0.6);
    assert_eq!(normal.step_scale(f64::NEG_INFINITY), 1.5);
    assert_eq!(normal.step_scale(f64::NAN), 1.5);

    assert_eq!(pin_window_title(UiLocale::EnUs, None), "NiriDesk Pin");
    assert_eq!(pin_window_title(UiLocale::ZhCn, None), "NiriDesk 贴图");
    assert_eq!(pin_window_title(UiLocale::EnUs, Some("")), "NiriDesk Pin");
    assert_eq!(
        pin_window_title(UiLocale::EnUs, Some(BIDI_ALL_17)),
        "NiriDesk Pin"
    );
    assert_eq!(
        pin_window_title(UiLocale::ZhCn, Some(BIDI_ALL_17)),
        "NiriDesk 贴图"
    );
    assert_eq!(
        pin_window_title(UiLocale::EnUs, Some(&format!("shot{BIDI_ALL_17}\n.png"))),
        "NiriDesk Pin — shot .png"
    );

    let long_name = "a".repeat(MAX_PIN_TITLE_NAME_CHARS + 50);
    let expected_en = format!("NiriDesk Pin — {}", "a".repeat(MAX_PIN_TITLE_NAME_CHARS));
    assert_eq!(pin_window_title(UiLocale::EnUs, Some(&long_name)), expected_en);
}

#[test]
fn pin_ui_copy_passes_strict_single_language_validator() {
    let zh = collect_pin_ui_copy(UiLocale::ZhCn);
    let en = collect_pin_ui_copy(UiLocale::EnUs);
    assert!(!zh.is_empty());
    assert_eq!(zh.len(), en.len());

    for (locale, items) in [(UiLocale::ZhCn, zh), (UiLocale::EnUs, en)] {
        for copy in items {
            assert_eq!(
                validate_single_language_copy(locale, &copy),
                Ok(()),
                "Pin UI string {copy:?} violated strict {locale:?} policy"
            );
        }
    }
}

#[test]
fn sanitize_and_title_handle_astral_utf8_exact_limits_and_unicode_digits() {
    // Astral-plane (4-byte UTF-8) chars truncate cleanly on scalar boundaries without panicking.
    assert_eq!(sanitize_pin_text("🚀🎉🔥✨", 2), "🚀🎉");
    assert_eq!(sanitize_pin_text("  🚀\u{202E}\t🎉  ", 3), "🚀 🎉");

    // Multiple consecutive ANSI CSI sequences collapse cleanly without stray fragments.
    assert_eq!(
        sanitize_pin_text("\x1b[1m\x1b[32mhello\x1b[0m\x1b[K world\x1b[m", 32),
        "hello world"
    );

    // Exact MAX_PIN_TITLE_NAME_CHARS vs +1 boundary for ZhCn locale.
    let exact_name = "图".repeat(MAX_PIN_TITLE_NAME_CHARS);
    let over_name = "图".repeat(MAX_PIN_TITLE_NAME_CHARS + 1);
    let expected_zh = format!("NiriDesk 贴图 — {exact_name}");
    assert_eq!(pin_window_title(UiLocale::ZhCn, Some(&exact_name)), expected_zh);
    assert_eq!(pin_window_title(UiLocale::ZhCn, Some(&over_name)), expected_zh);

    // Exact valid milli-value roundtrip in PinViewState::from_args.
    let args_mid = PinArgs {
        copy_text: true,
        file: PathBuf::from("mid.png"),
        opacity_milli: Some(500),
        scale_milli: Some(1250),
        json: false,
    };
    let mid = PinViewState::from_args(&args_mid);
    assert_eq!(mid.opacity, 0.5);
    assert_eq!(mid.scale, 1.25);
    assert_eq!(mid.opacity_label(), "50%");
    assert_eq!(mid.scale_label(), "1.25×");

    // Window dimensions clamp both min and max bounds under extreme scales.
    assert_eq!(
        PinViewState::new(1.0, 4.0).window_dimensions(1200, 1200),
        (3840, 3840)
    );
    assert_eq!(
        PinViewState::new(1.0, 0.25).window_dimensions(200, 200),
        (PIN_MIN_WINDOW_PX, PIN_MIN_WINDOW_PX)
    );

    // Fullwidth digits and non-ASCII whitespace-only inputs are rejected by CLI numeric parsers.
    for raw in ["０.５", "５０%", "\u{00A0}", "\u{3000}", "\u{2003}"] {
        assert!(parse_opacity_milli(raw).is_err(), "opacity should reject {raw:?}");
        assert!(parse_scale_milli(raw).is_err(), "scale should reject {raw:?}");
    }
}
