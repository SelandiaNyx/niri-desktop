//! Unit tests for Pin-to-Screen state clamping, numeric parsers, prgname, concurrency guard,
//! and strict single-language copy compliance.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use niridesk_design::{UiLocale, validate_single_language_copy};

use super::state::{pin_window_title, sanitize_pin_text};
use super::{
    CAPTURE_PRGNAME, PIN_MIN_WINDOW_PX, PIN_OPACITY_MAX, PIN_OPACITY_MIN, PIN_SCALE_MAX,
    PIN_SCALE_MIN, PinViewState, ScanInFlightGuard, clamp_pin_opacity, clamp_pin_scale,
    collect_pin_ui_copy, ensure_capture_prgname, parse_opacity_milli, parse_scale_milli,
};

#[test]
fn opacity_and_scale_clamping_handle_bounds_and_non_finite() {
    assert_eq!(clamp_pin_opacity(0.0), PIN_OPACITY_MIN);
    assert_eq!(clamp_pin_opacity(-5.0), PIN_OPACITY_MIN);
    assert_eq!(clamp_pin_opacity(2.5), PIN_OPACITY_MAX);
    assert_eq!(clamp_pin_opacity(f64::NAN), PIN_OPACITY_MAX);
    assert_eq!(clamp_pin_opacity(f64::INFINITY), PIN_OPACITY_MAX);

    assert_eq!(clamp_pin_scale(0.01), PIN_SCALE_MIN);
    assert_eq!(clamp_pin_scale(10.0), PIN_SCALE_MAX);
    assert_eq!(clamp_pin_scale(f64::NAN), 1.0);
    assert_eq!(clamp_pin_scale(f64::NEG_INFINITY), 1.0);

    let mut st = PinViewState::default();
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
}

#[test]
fn cli_numeric_parsers_and_window_dimensions_clamp_cleanly() {
    assert_eq!(parse_opacity_milli("0.1").unwrap(), 250);
    assert_eq!(parse_opacity_milli("80%").unwrap(), 800);
    assert_eq!(parse_opacity_milli("1.5").unwrap(), 1000);
    assert!(parse_opacity_milli("abc").is_err());
    assert!(parse_opacity_milli("NaN").is_err());

    assert_eq!(parse_scale_milli("0.1").unwrap(), 250);
    assert_eq!(parse_scale_milli("150%").unwrap(), 1500);
    assert_eq!(parse_scale_milli("9.0").unwrap(), 4000);
    assert!(parse_scale_milli("xyz").is_err());

    let st = PinViewState::new(0.8, 2.0);
    assert_eq!(st.window_dimensions(320, 200), (640, 400));
    let tiny = PinViewState::new(1.0, 0.25);
    assert_eq!(tiny.window_dimensions(80, 40), (PIN_MIN_WINDOW_PX, PIN_MIN_WINDOW_PX));
}

#[test]
fn ensure_capture_prgname_sets_exact_niri_rule_id() {
    ensure_capture_prgname();
    assert_eq!(glib::prgname().as_deref(), Some(CAPTURE_PRGNAME));
    // Idempotent second call keeps the exact same prgname.
    ensure_capture_prgname();
    assert_eq!(glib::prgname().as_deref(), Some(CAPTURE_PRGNAME));
}

#[test]
fn scan_in_flight_guard_blocks_overlap_and_releases_on_drop() {
    let guard = ScanInFlightGuard::new();
    assert!(!guard.is_busy());

    let permit = guard.try_acquire().expect("first acquire must succeed");
    assert!(guard.is_busy());
    assert!(guard.try_acquire().is_none());

    drop(permit);
    assert!(!guard.is_busy());

    // Subsequent acquire succeeds after RAII release.
    let permit2 = guard.try_acquire().expect("re-acquire after drop must succeed");
    assert!(guard.is_busy());
    drop(permit2);
    assert!(!guard.is_busy());
}

#[test]
fn scan_in_flight_guard_allows_exactly_one_concurrent_thread() {
    let guard = ScanInFlightGuard::new();
    let barrier = Arc::new(std::sync::Barrier::new(2));
    let wins = Arc::new(std::sync::atomic::AtomicUsize::new(0));

    let mut handles = Vec::new();
    for _ in 0..2 {
        let g = guard.clone();
        let b = Arc::clone(&barrier);
        let w = Arc::clone(&wins);
        handles.push(std::thread::spawn(move || {
            b.wait();
            if let Some(_permit) = g.try_acquire() {
                w.fetch_add(1, Ordering::AcqRel);
                std::thread::sleep(Duration::from_millis(30));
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
fn pin_ui_copy_passes_strict_single_language_validator() {
    for locale in UiLocale::ALL {
        for copy in collect_pin_ui_copy(locale) {
            assert_eq!(
                validate_single_language_copy(locale, &copy),
                Ok(()),
                "Pin UI string {copy:?} violated strict {locale:?} policy"
            );
        }
    }
}

#[test]
fn non_finite_fields_steps_and_bidi_sanitization_are_guarded() {
    let mut bad = PinViewState {
        opacity: f64::NAN,
        scale: f64::INFINITY,
    };
    assert_eq!(bad.window_dimensions(200, 100), (200, 100));
    assert_eq!(bad.opacity_label(), "100%");
    assert_eq!(bad.scale_label(), "1.0×");
    assert_eq!(bad.step_opacity(f64::NAN), PIN_OPACITY_MAX);
    assert_eq!(bad.step_scale(f64::NEG_INFINITY), 1.0);

    let mut normal = PinViewState::new(0.6, 1.5);
    assert_eq!(normal.step_opacity(f64::NAN), 0.6);
    assert_eq!(normal.step_scale(f64::INFINITY), 1.5);

    let bidi_all = "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}";
    let dirty = format!("foo\x1b[31m{bidi_all}\nbar\x00  baz");
    assert_eq!(sanitize_pin_text(&dirty, 32), "foo bar baz");
    assert_eq!(sanitize_pin_text("abcdefghij", 4), "abcd");

    let title = pin_window_title(UiLocale::EnUs, Some(&format!("shot{bidi_all}.png")));
    assert_eq!(title, "NiriDesk Pin — shot.png");
    assert_eq!(pin_window_title(UiLocale::EnUs, Some(bidi_all)), "NiriDesk Pin");

    let err = parse_opacity_milli(&format!("bad{bidi_all}\x1b[31m")).unwrap_err().to_string();
    assert!(!err.contains('\u{202E}') && !err.contains('\x1b'));
    assert!(parse_scale_milli(&"1".repeat(80)).is_err());
}
