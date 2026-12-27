//! Unit tests for Stage 5 pure contracts: island namespace verification,
//! fail-closed coverage/RSS/FD gating, restore-ack checks, pacing delays,
//! and theme-storm deterministic step selection.
//!
//! Pure in-memory tests with zero IPC sockets, zero GTK, zero `env::set_var`,
//! zero hardcoded host paths, and zero `niridesk-sys` dependency.

use std::path::PathBuf;

use niridesk_design::all_presets;
use niridesk_ipc::{DaemonResponse, DockEdge, ErrorCode, MonkeyProbeReport, RailStyle};

use super::super::types::{MonkeyConfig, MonkeyRng, MonkeyThresholds};
use super::gates::{Stage5Coverage, evaluate_stage5_gates};
use super::island_matrix::{
    FLOATING_CORE_ISLANDS, SATELLITE_ISLANDS, verify_rail_island_namespaces,
};
use super::stage5_pace_delay;
use super::theme_storm::{eye_care_for_step, select_theme_swap};
use super::toggles_and_restore::check_restore_ack;

/// Canonical 17 Unicode Bidi override/isolate/mark and invisible format scalars.
const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// Representative 18 Unicode whitespace scalars spanning ASCII, C1, Latin-1,
/// Ogham, General Punctuation, Line/Paragraph separators, and Ideographic space.
const UNICODE_WS_18: [char; 18] = [
    '\t', '\n', '\u{000B}', '\u{000C}', '\r', ' ', '\u{0085}', '\u{00A0}', '\u{1680}', '\u{2000}',
    '\u{2003}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}', '\u{2002}',
];

const ALL_EDGES: [DockEdge; 4] = [
    DockEdge::Left,
    DockEdge::Right,
    DockEdge::Top,
    DockEdge::Bottom,
];

fn sample_health(rss_kib: u64, open_fds: u32, warnings: Vec<String>) -> MonkeyProbeReport {
    MonkeyProbeReport {
        ok: warnings.is_empty(),
        rss_kib,
        open_fds,
        mapped_surfaces: Vec::new(),
        widget_count: 0,
        last_dispatch_latency_us: 0,
        dropped_frames: 0,
        warnings,
    }
}

fn full_coverage(expected_presets: usize) -> Stage5Coverage {
    Stage5Coverage {
        edges_seen: ["left", "right", "top", "bottom"]
            .into_iter()
            .map(str::to_string)
            .collect(),
        rail_styles_seen: ["floating_islands", "unified_spine"]
            .into_iter()
            .map(str::to_string)
            .collect(),
        locales_seen: ["en_US", "zh_CN"].into_iter().map(str::to_string).collect(),
        presets_seen: all_presets()
            .iter()
            .take(expected_presets)
            .map(|p| p.id.to_string())
            .collect(),
        profiles_seen: ["ArchitecturalCrisp", "SoftTactile", "TechnicalChamfer"]
            .into_iter()
            .map(str::to_string)
            .collect(),
    }
}

fn c0_c1_controls() -> Vec<char> {
    ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
        .collect()
}

fn dummy_config(wayland_input: bool, reclaim_settle_ms: u64) -> MonkeyConfig {
    MonkeyConfig {
        socket_path: PathBuf::from("nonexistent.sock"),
        seed: 1,
        rounds: 1,
        warmup_ops: 0,
        jitter_max_ms: 0,
        reclaim_settle_ms,
        dbus_address: None,
        wayland_input,
        report_path: None,
        thresholds: MonkeyThresholds::default(),
    }
}

#[test]
fn floating_islands_requires_core_trio_and_allows_elastic_satellites() {
    let core_only: Vec<String> = FLOATING_CORE_ISLANDS
        .into_iter()
        .map(str::to_string)
        .collect();

    for edge in ALL_EDGES {
        let mut failures = Vec::new();
        verify_rail_island_namespaces(RailStyle::FloatingIslands, edge, &core_only, &mut failures);
        assert!(
            failures.is_empty(),
            "core trio alone must pass on {edge:?}: {failures:?}"
        );

        let mut with_satellites = core_only.clone();
        with_satellites.push("niridesk-rail-apps".to_string());
        with_satellites.push("niridesk-rail-telemetry".to_string());
        verify_rail_island_namespaces(
            RailStyle::FloatingIslands,
            edge,
            &with_satellites,
            &mut failures,
        );
        assert!(
            failures.is_empty(),
            "elastic satellites allowed on {edge:?}: {failures:?}"
        );
    }

    for missing in FLOATING_CORE_ISLANDS {
        let partial: Vec<String> = FLOATING_CORE_ISLANDS
            .into_iter()
            .filter(|&s| s != missing)
            .map(str::to_string)
            .collect();
        let mut f = Vec::new();
        verify_rail_island_namespaces(RailStyle::FloatingIslands, DockEdge::Top, &partial, &mut f);
        assert_eq!(f.len(), 1);
        assert!(f[0].contains(missing), "unexpected error: {f:?}");
    }

    let mut all_missing = Vec::new();
    verify_rail_island_namespaces(
        RailStyle::FloatingIslands,
        DockEdge::Left,
        &[],
        &mut all_missing,
    );
    assert_eq!(all_missing.len(), FLOATING_CORE_ISLANDS.len());
}

#[test]
fn unified_spine_requires_primary_and_forbids_every_satellite() {
    for edge in ALL_EDGES {
        let mut failures = Vec::new();
        verify_rail_island_namespaces(
            RailStyle::UnifiedSpine,
            edge,
            &["niridesk-rail".to_string(), "niridesk-osd".to_string()],
            &mut failures,
        );
        assert!(
            failures.is_empty(),
            "primary + unrelated surface must pass on {edge:?}: {failures:?}"
        );
    }

    let mut missing_primary = Vec::new();
    verify_rail_island_namespaces(
        RailStyle::UnifiedSpine,
        DockEdge::Left,
        &[],
        &mut missing_primary,
    );
    assert_eq!(missing_primary.len(), 1);
    assert!(missing_primary[0].contains("niridesk-rail"));

    for forbidden in SATELLITE_ISLANDS {
        let mapped = vec!["niridesk-rail".to_string(), forbidden.to_string()];
        let mut f = Vec::new();
        verify_rail_island_namespaces(RailStyle::UnifiedSpine, DockEdge::Left, &mapped, &mut f);
        assert_eq!(f.len(), 1);
        assert!(f[0].contains(forbidden), "unexpected error: {f:?}");
    }

    // Missing primary + all 4 satellites => 5 distinct failures.
    let all_satellites: Vec<String> = SATELLITE_ISLANDS.into_iter().map(str::to_string).collect();
    let mut combined = Vec::new();
    verify_rail_island_namespaces(
        RailStyle::UnifiedSpine,
        DockEdge::Bottom,
        &all_satellites,
        &mut combined,
    );
    assert_eq!(combined.len(), 1 + SATELLITE_ISLANDS.len());
}

#[test]
fn island_namespace_matching_rejects_bidi_control_and_unicode_ws_spoofs() {
    let controls = c0_c1_controls();
    assert_eq!(controls.len(), 65);
    assert_eq!(ALL_17_BIDI.len(), 17);
    assert_eq!(UNICODE_WS_18.len(), 18);

    for ch in ALL_17_BIDI
        .into_iter()
        .chain(controls)
        .chain(UNICODE_WS_18)
    {
        let spoofed_primary = format!("niridesk-rail{ch}");
        let mut f_float = Vec::new();
        verify_rail_island_namespaces(
            RailStyle::FloatingIslands,
            DockEdge::Left,
            &[
                spoofed_primary.clone(),
                "niridesk-rail-center".to_string(),
                "niridesk-rail-end".to_string(),
            ],
            &mut f_float,
        );
        assert_eq!(
            f_float.len(),
            1,
            "spoofed core island {ch:?} must not satisfy FloatingIslands"
        );

        let mut f_spine = Vec::new();
        verify_rail_island_namespaces(
            RailStyle::UnifiedSpine,
            DockEdge::Left,
            &[spoofed_primary],
            &mut f_spine,
        );
        assert_eq!(
            f_spine.len(),
            1,
            "spoofed primary island {ch:?} must not satisfy UnifiedSpine"
        );
    }

    // In `UnifiedSpine`, spoofed/Bidi/control/whitespace-padded satellite names MUST be rejected
    // while unrelated surfaces (including `niridesk-rail-tooltip`) stay allowed.
    for sat in SATELLITE_ISLANDS {
        for ch in ALL_17_BIDI
            .into_iter()
            .chain(c0_c1_controls())
            .chain(UNICODE_WS_18)
        {
            for spoofed in [format!("{sat}{ch}"), format!("{ch}{sat}")] {
                let mut f_spoofed_sat = Vec::new();
                verify_rail_island_namespaces(
                    RailStyle::UnifiedSpine,
                    DockEdge::Right,
                    &["niridesk-rail".to_string(), spoofed],
                    &mut f_spoofed_sat,
                );
                assert_eq!(
                    f_spoofed_sat.len(),
                    1,
                    "spoofed satellite {sat:?} with {ch:?} must be rejected in UnifiedSpine"
                );
                assert!(f_spoofed_sat[0].contains(sat));
            }
        }
    }
    let mut f_tooltip = Vec::new();
    verify_rail_island_namespaces(
        RailStyle::UnifiedSpine,
        DockEdge::Right,
        &[
            "niridesk-rail".to_string(),
            "niridesk-rail-tooltip".to_string(),
        ],
        &mut f_tooltip,
    );
    assert!(f_tooltip.is_empty(), "tooltip surface must stay allowed");
}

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
