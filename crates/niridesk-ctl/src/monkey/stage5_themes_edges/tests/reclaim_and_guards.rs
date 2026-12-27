//! Stage 5 gate evaluation, reclaim delta, overflow/spoof guards, theme-storm
//! deterministic step selection, restore-ack, and pacing-delay tests.
//!
//! Pure in-memory tests covering `evaluate_stage5_gates`, `eye_care_for_step`,
//! `select_theme_swap`, `check_restore_ack`, and `stage5_pace_delay`.

use niridesk_design::all_presets;
use niridesk_ipc::{DaemonResponse, ErrorCode};

use super::super::super::types::{MonkeyRng, MonkeyThresholds};
use super::super::gates::{Stage5Coverage, evaluate_stage5_gates};
use super::super::stage5_pace_delay;
use super::super::theme_storm::{eye_care_for_step, select_theme_swap};
use super::super::toggles_and_restore::check_restore_ack;
use super::{ALL_17_BIDI, dummy_config, full_coverage, sample_health};

#[test]
fn evaluate_stage5_gates_passes_at_exact_thresholds_and_negative_deltas() {
    let thresholds = MonkeyThresholds::default();
    let baseline = sample_health(100_000, 32, Vec::new());
    let post = sample_health(
        100_000 + thresholds.max_rss_delta_kib as u64,
        32 + thresholds.max_fd_delta as u32,
        Vec::new(),
    );
    let coverage = full_coverage(19);
    let mut failures = Vec::new();
    let mut invariants = Vec::new();

    evaluate_stage5_gates(
        38,
        19,
        &baseline,
        &post,
        &thresholds,
        &coverage,
        &mut failures,
        &mut invariants,
    );

    assert!(failures.is_empty(), "exact boundary must pass: {failures:?}");
    assert_eq!(invariants.len(), 1);
    assert!(invariants[0].contains("38 hot-swaps"));

    // Reclaimed RSS and closed FDs (negative deltas) must pass cleanly.
    let reclaimed = sample_health(50_000, 16, Vec::new());
    let mut neg_failures = Vec::new();
    let mut neg_invariants = Vec::new();
    evaluate_stage5_gates(
        0,
        0,
        &baseline,
        &reclaimed,
        &thresholds,
        &full_coverage(0),
        &mut neg_failures,
        &mut neg_invariants,
    );
    assert!(neg_failures.is_empty(), "{neg_failures:?}");
    assert_eq!(neg_invariants.len(), 1);
}

#[test]
fn evaluate_stage5_gates_fails_closed_individually_and_collectively() {
    let thresholds = MonkeyThresholds::default();
    let baseline = sample_health(100_000, 32, Vec::new());
    let post_bad = sample_health(
        100_000 + thresholds.max_rss_delta_kib as u64 + 1,
        32 + thresholds.max_fd_delta as u32 + 1,
        vec!["css warning".to_string()],
    );
    let incomplete = Stage5Coverage::default();
    let mut all_failures = Vec::new();
    let mut invariants = Vec::new();

    evaluate_stage5_gates(
        38,
        19,
        &baseline,
        &post_bad,
        &thresholds,
        &incomplete,
        &mut all_failures,
        &mut invariants,
    );

    // 5 coverage checks + 1 warning check + 1 RSS delta + 1 FD delta = 8 failures.
    assert_eq!(
        all_failures.len(),
        8,
        "expected all 8 gates to fail: {all_failures:?}"
    );
    assert!(invariants.is_empty());

    // Isolate each single failure gate so none can mask another.
    let mut single_cov_cases = Vec::new();
    let mut c1 = full_coverage(19);
    c1.rail_styles_seen.remove("unified_spine");
    single_cov_cases.push(("rail_styles", c1, "RailStyles"));
    let mut c2 = full_coverage(19);
    c2.edges_seen.remove("bottom");
    single_cov_cases.push(("edges", c2, "DockEdges"));
    let mut c3 = full_coverage(19);
    c3.locales_seen.remove("en_US");
    single_cov_cases.push(("locales", c3, "locales"));
    let mut c4 = full_coverage(19);
    c4.presets_seen.remove(all_presets()[0].id);
    single_cov_cases.push(("presets", c4, "presets"));
    let mut c5 = full_coverage(19);
    c5.profiles_seen.remove("TechnicalChamfer");
    single_cov_cases.push(("profiles", c5, "CornerProfiles"));

    for (label, cov, needle) in single_cov_cases {
        let mut f = Vec::new();
        let mut inv = Vec::new();
        evaluate_stage5_gates(38, 19, &baseline, &baseline, &thresholds, &cov, &mut f, &mut inv);
        assert_eq!(f.len(), 1, "{label}: {f:?}");
        assert!(f[0].contains(needle), "{label}: {f:?}");
        assert!(inv.is_empty());
    }

    for (label, post, needle) in [
        (
            "warning",
            sample_health(100_000, 32, vec!["warn".to_string()]),
            "warnings",
        ),
        (
            "rss",
            sample_health(100_000 + thresholds.max_rss_delta_kib as u64 + 1, 32, Vec::new()),
            "RSS delta",
        ),
        (
            "fd",
            sample_health(100_000, 32 + thresholds.max_fd_delta as u32 + 1, Vec::new()),
            "FD delta",
        ),
    ] {
        let mut f = Vec::new();
        let mut inv = Vec::new();
        evaluate_stage5_gates(
            38,
            19,
            &baseline,
            &post,
            &thresholds,
            &full_coverage(19),
            &mut f,
            &mut inv,
        );
        assert_eq!(f.len(), 1, "{label}: {f:?}");
        assert!(f[0].contains(needle), "{label}: {f:?}");
        assert!(inv.is_empty());
    }
}

#[test]
fn evaluate_stage5_gates_rejects_rss_overflow_bogus_coverage_and_formats_thresholds() {
    let thresholds = MonkeyThresholds::default();
    let baseline = sample_health(0, 0, Vec::new());

    // `u64::MAX` RSS reading must not wrap to `-1` via `u64 as i64` cast.
    let overflow_post = sample_health(u64::MAX, 0, Vec::new());
    let mut overflow_failures = Vec::new();
    let mut overflow_invariants = Vec::new();
    evaluate_stage5_gates(
        2,
        1,
        &baseline,
        &overflow_post,
        &thresholds,
        &full_coverage(1),
        &mut overflow_failures,
        &mut overflow_invariants,
    );
    assert_eq!(overflow_failures.len(), 1, "{overflow_failures:?}");
    assert!(
        overflow_failures[0].contains("+18446744073709551615 KiB"),
        "expected exact i128 delta, got {:?}",
        overflow_failures[0]
    );
    assert!(overflow_invariants.is_empty());

    // Extreme negative delta (`0 - u64::MAX`) must stay exact and pass cleanly.
    let mut neg_overflow_failures = Vec::new();
    let mut neg_overflow_invariants = Vec::new();
    evaluate_stage5_gates(
        2,
        1,
        &overflow_post,
        &baseline,
        &thresholds,
        &full_coverage(1),
        &mut neg_overflow_failures,
        &mut neg_overflow_invariants,
    );
    assert!(neg_overflow_failures.is_empty(), "{neg_overflow_failures:?}");
    assert!(
        neg_overflow_invariants[0].contains("RSS delta=-18446744073709551615 KiB"),
        "{neg_overflow_invariants:?}"
    );

    // Arbitrary Bidi/control/whitespace strings must fail all 5 canonical coverage gates.
    let bogus_cov = Stage5Coverage {
        edges_seen: ["\u{202E}", "\x00", "   ", "bogus"]
            .into_iter()
            .map(str::to_string)
            .collect(),
        rail_styles_seen: ["", "\u{200B}"].into_iter().map(str::to_string).collect(),
        locales_seen: ["\u{3000}", "\x1b"].into_iter().map(str::to_string).collect(),
        presets_seen: ["\u{FEFF}"].into_iter().map(str::to_string).collect(),
        profiles_seen: ["a", "b", "c"].into_iter().map(str::to_string).collect(),
    };
    let mut bogus_failures = Vec::new();
    let mut bogus_invariants = Vec::new();
    evaluate_stage5_gates(
        1,
        1,
        &baseline,
        &baseline,
        &thresholds,
        &bogus_cov,
        &mut bogus_failures,
        &mut bogus_invariants,
    );
    assert_eq!(
        bogus_failures.len(),
        5,
        "all 5 coverage gates must reject non-canonical members: {bogus_failures:?}"
    );
    assert!(bogus_invariants.is_empty());

    // Even when all canonical members are present, an extra spoofed entry must still fail.
    let mut extra_cov = full_coverage(19);
    extra_cov.rail_styles_seen.insert("unified_spine\u{202E}".to_string());
    let mut extra_failures = Vec::new();
    let mut extra_invariants = Vec::new();
    evaluate_stage5_gates(
        38,
        19,
        &baseline,
        &baseline,
        &thresholds,
        &extra_cov,
        &mut extra_failures,
        &mut extra_invariants,
    );
    assert_eq!(extra_failures.len(), 1, "{extra_failures:?}");
    assert!(extra_failures[0].contains("RailStyles"));
    assert!(extra_invariants.is_empty());

    // Summary must format live `thresholds.max_rss_delta_kib` and `thresholds.max_fd_delta`.
    let custom = MonkeyThresholds {
        max_rss_delta_kib: 1024,
        max_fd_delta: 2,
        ..MonkeyThresholds::default()
    };
    let mut custom_failures = Vec::new();
    let mut custom_invariants = Vec::new();
    evaluate_stage5_gates(
        1,
        1,
        &baseline,
        &baseline,
        &custom,
        &full_coverage(1),
        &mut custom_failures,
        &mut custom_invariants,
    );
    assert!(custom_failures.is_empty(), "{custom_failures:?}");
    assert!(
        custom_invariants[0].contains("<= +1024 KiB"),
        "{custom_invariants:?}"
    );
    assert!(
        custom_invariants[0].contains("<= +2)"),
        "{custom_invariants:?}"
    );
    assert!(!custom_invariants[0].contains("24,576"));
}

#[test]
fn theme_storm_helpers_rotate_eye_care_and_cover_all_presets_deterministically() {
    assert_eq!(eye_care_for_step(0), "standard");
    assert_eq!(eye_care_for_step(1), "standard");
    assert_eq!(eye_care_for_step(2), "comfort");
    assert_eq!(eye_care_for_step(3), "comfort");
    assert_eq!(eye_care_for_step(4), "night_warm");
    assert_eq!(eye_care_for_step(5), "night_warm");
    assert_eq!(eye_care_for_step(6), "standard");
    assert!(matches!(
        eye_care_for_step(usize::MAX),
        "standard" | "comfort" | "night_warm"
    ));

    let presets = all_presets();
    assert!(!presets.is_empty());
    for preset in presets {
        assert!(!preset.id.is_empty());
        assert!(
            !preset.id.chars().any(|c| c.is_control()
                || c.is_whitespace()
                || ALL_17_BIDI.contains(&c)),
            "preset id {:?} contains forbidden characters",
            preset.id
        );
    }

    let base_swaps = presets.len() * 2;
    let mut rng_a = MonkeyRng::new(42);
    for step in 0..base_swaps {
        let (p, dark) = select_theme_swap(presets, step, base_swaps, &mut rng_a);
        assert_eq!(p.id, presets[step / 2].id);
        assert_eq!(dark, step.is_multiple_of(2));
    }

    // Beyond `base_swaps` (including `usize::MAX`), selection must be deterministic per seed.
    let mut rng_b = MonkeyRng::new(42);
    for step in [base_swaps, base_swaps + 7, usize::MAX] {
        let (pa, da) = select_theme_swap(presets, step, base_swaps, &mut rng_a);
        let (pb, db) = select_theme_swap(presets, step, base_swaps, &mut rng_b);
        assert_eq!(pa.id, pb.id);
        assert_eq!(da, db);
    }
}

#[test]
fn check_restore_ack_and_pace_delay_cover_all_error_and_timing_boundaries() {
    let mut failures = Vec::new();
    check_restore_ack(
        "SetDockEdge",
        &DaemonResponse::Ack {
            message: "rail_edge=left".to_string(),
        },
        &mut failures,
    );
    assert!(failures.is_empty());

    for code in [
        ErrorCode::InvalidArgument,
        ErrorCode::UnsupportedOperation,
        ErrorCode::SubsystemUnavailable,
        ErrorCode::InternalError,
    ] {
        let before = failures.len();
        check_restore_ack(
            "ReloadTheme",
            &DaemonResponse::Error {
                code,
                message: "boom".to_string(),
            },
            &mut failures,
        );
        assert_eq!(failures.len(), before + 1);
        assert!(failures[before].contains("ReloadTheme"));
    }

    check_restore_ack(
        "SetLocale",
        &DaemonResponse::Pong {
            pid: 1,
            protocol_version: 1,
            timestamp_ns: 0,
        },
        &mut failures,
    );
    assert_eq!(failures.len(), 5);
    assert!(failures[4].contains("expected Ack"));

    assert_eq!(stage5_pace_delay(&dummy_config(false, 0)), None);
    assert_eq!(
        stage5_pace_delay(&dummy_config(false, 1)),
        Some(std::time::Duration::from_millis(4))
    );
    assert_eq!(
        stage5_pace_delay(&dummy_config(false, u64::MAX)),
        Some(std::time::Duration::from_millis(4))
    );
    assert_eq!(
        stage5_pace_delay(&dummy_config(true, 0)),
        Some(std::time::Duration::from_millis(6))
    );
    assert_eq!(
        stage5_pace_delay(&dummy_config(true, u64::MAX)),
        Some(std::time::Duration::from_millis(6))
    );
}
