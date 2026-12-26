//! Unit tests for `kernel_modules::tunables_card`.
//!
//! What this file owns: pure headless edge-case tests for `clamp_parallel_downloads` and its
//! boundary agreement with `niridesk_sys::validate_pacman_parallel_downloads`.
//! What this file does NOT own: GTK widget construction/wiring (`widgets.rs`, `actions_wire/`),
//! Polkit copy formatters (`actions_wire/tests.rs`), or `niridesk-sys` parser/patcher tests.

use niridesk_sys::validate_pacman_parallel_downloads;

use super::clamp_parallel_downloads;

#[test]
fn clamp_parallel_downloads_guards_non_finite_and_bounds() {
    assert_eq!(clamp_parallel_downloads(f64::NAN), 5);
    assert_eq!(clamp_parallel_downloads(f64::INFINITY), 5);
    assert_eq!(clamp_parallel_downloads(f64::NEG_INFINITY), 5);
    assert_eq!(clamp_parallel_downloads(-5.0), 1);
    assert_eq!(clamp_parallel_downloads(0.0), 1);
    assert_eq!(clamp_parallel_downloads(5.4), 5);
    assert_eq!(clamp_parallel_downloads(32.0), 32);
    assert_eq!(clamp_parallel_downloads(100.0), 32);
}

#[test]
fn clamp_parallel_downloads_handles_negative_nan_payloads_and_infinities() {
    let non_finite = [
        f64::NAN,
        -f64::NAN,
        f64::from_bits(0x7ff8_0000_0000_0001),
        f64::from_bits(0xfff8_0000_0000_0042),
        f64::INFINITY,
        f64::NEG_INFINITY,
    ];
    for raw in non_finite {
        let out = clamp_parallel_downloads(raw);
        assert_eq!(out, 5, "expected safe default 5 for non-finite {raw:?}");
        assert!(validate_pacman_parallel_downloads(out).is_ok());
    }
}

#[test]
fn clamp_parallel_downloads_handles_signed_zero_subnormals_and_extreme_finites() {
    let clamp_low = [
        0.0,
        -0.0,
        f64::MIN_POSITIVE,
        -f64::MIN_POSITIVE,
        f64::from_bits(0x0000_0000_0000_0001),
        f64::from_bits(0x8000_0000_0000_0001),
        -f64::EPSILON,
        1.0 - f64::EPSILON,
        1.0 + f64::EPSILON,
        -1e300,
        i64::MIN as f64,
        f64::MIN,
    ];
    for raw in clamp_low {
        let out = clamp_parallel_downloads(raw);
        assert_eq!(out, 1, "expected lower clamp 1 for {raw:?}");
        assert!(validate_pacman_parallel_downloads(out).is_ok());
    }

    let clamp_high = [
        32.0 - f64::EPSILON,
        32.0 + f64::EPSILON,
        (u32::MAX as f64) + 10.0,
        i64::MAX as f64,
        1e300,
        f64::MAX,
    ];
    for raw in clamp_high {
        let out = clamp_parallel_downloads(raw);
        assert_eq!(out, 32, "expected upper clamp 32 for {raw:?}");
        assert!(validate_pacman_parallel_downloads(out).is_ok());
    }
}

#[test]
fn clamp_parallel_downloads_rounds_halfway_ties_away_from_zero() {
    let cases = [
        (-100.5, 1),
        (-0.5, 1),
        (0.4999, 1),
        (0.5, 1),
        (1.4999, 1),
        (1.5, 2),
        (2.5, 3),
        (4.4999, 4),
        (4.5, 5),
        (5.0, 5),
        (5.4999, 5),
        (5.5, 6),
        (7.5, 8),
        (8.0, 8),
        (9.5, 10),
        (10.0, 10),
        (31.4999, 31),
        (31.5, 32),
        (32.4999, 32),
        (32.5, 32),
    ];
    for (raw, expected) in cases {
        let out = clamp_parallel_downloads(raw);
        assert_eq!(out, expected, "unexpected rounding result for {raw}");
        assert!(validate_pacman_parallel_downloads(out).is_ok());
    }
}

#[test]
fn clamp_parallel_downloads_is_monotone_and_satisfies_sys_validator() {
    assert!(validate_pacman_parallel_downloads(0).is_err());
    assert!(validate_pacman_parallel_downloads(33).is_err());
    assert!(validate_pacman_parallel_downloads(clamp_parallel_downloads(0.0)).is_ok());
    assert!(validate_pacman_parallel_downloads(clamp_parallel_downloads(33.0)).is_ok());

    let mut prev = clamp_parallel_downloads(-10.0);
    for step in -40_i32..=160_i32 {
        let raw = f64::from(step) * 0.25;
        let out = clamp_parallel_downloads(raw);
        assert!(
            (1..=32).contains(&out),
            "clamped value {out} out of 1..=32 for {raw}"
        );
        assert!(
            validate_pacman_parallel_downloads(out).is_ok(),
            "sys validator rejected {out} (from {raw})"
        );
        assert!(
            out >= prev,
            "non-monotone output for {raw}: {out} < {prev}"
        );
        prev = out;
    }
}
