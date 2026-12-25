//! Focused unit tests for Stage 5 pure contracts: island namespace verification,
//! fail-closed coverage/RSS/FD gating, and theme-storm deterministic step selection.
//!
//! Pure in-memory tests with zero IPC sockets, zero GTK, and zero `niridesk-sys` dependency.

use niridesk_design::all_presets;
use niridesk_ipc::{DockEdge, MonkeyProbeReport, RailStyle};

use super::gates::{evaluate_stage5_gates, Stage5Coverage};
use super::island_matrix::{
    verify_rail_island_namespaces, FLOATING_CORE_ISLANDS, SATELLITE_ISLANDS,
};
use super::theme_storm::{eye_care_for_step, select_theme_swap};
use super::super::types::{MonkeyRng, MonkeyThresholds};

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
        presets_seen: (0..expected_presets).map(|i| format!("p{i}")).collect(),
        profiles_seen: ["A", "B", "C"].into_iter().map(str::to_string).collect(),
    }
}

#[test]
fn floating_islands_requires_core_trio_and_allows_elastic_satellites() {
    let mut failures = Vec::new();
    let core_only: Vec<String> = FLOATING_CORE_ISLANDS
        .into_iter()
        .map(str::to_string)
        .collect();
    verify_rail_island_namespaces(
        RailStyle::FloatingIslands,
        DockEdge::Left,
        &core_only,
        &mut failures,
    );
    assert!(failures.is_empty(), "core trio alone must pass: {failures:?}");

    let mut with_satellites = core_only;
    with_satellites.push("niridesk-rail-apps".to_string());
    with_satellites.push("niridesk-rail-telemetry".to_string());
    verify_rail_island_namespaces(
        RailStyle::FloatingIslands,
        DockEdge::Bottom,
        &with_satellites,
        &mut failures,
    );
    assert!(failures.is_empty(), "elastic satellites allowed: {failures:?}");

    for missing in FLOATING_CORE_ISLANDS {
        let partial: Vec<String> = FLOATING_CORE_ISLANDS
            .into_iter()
            .filter(|&s| s != missing)
            .map(str::to_string)
            .collect();
        let mut f = Vec::new();
        verify_rail_island_namespaces(RailStyle::FloatingIslands, DockEdge::Top, &partial, &mut f);
        assert_eq!(f.len(), 1);
        assert!(f[0].contains(missing), "unexpected error: {:?}", f);
    }
}

#[test]
fn unified_spine_requires_primary_and_forbids_every_satellite() {
    let mut failures = Vec::new();
    verify_rail_island_namespaces(
        RailStyle::UnifiedSpine,
        DockEdge::Right,
        &["niridesk-rail".to_string()],
        &mut failures,
    );
    assert!(failures.is_empty(), "primary only must pass: {failures:?}");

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
        assert!(f[0].contains(forbidden), "unexpected error: {:?}", f);
    }
}

#[test]
fn evaluate_stage5_gates_passes_at_exact_thresholds_and_records_invariant() {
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
}

#[test]
fn evaluate_stage5_gates_fails_closed_on_coverage_warning_rss_and_fd_breaches() {
    let thresholds = MonkeyThresholds::default();
    let baseline = sample_health(100_000, 32, Vec::new());
    let post = sample_health(
        100_000 + thresholds.max_rss_delta_kib as u64 + 1,
        32 + thresholds.max_fd_delta as u32 + 1,
        vec!["css warning".to_string()],
    );
    let incomplete = Stage5Coverage::default();
    let mut failures = Vec::new();
    let mut invariants = Vec::new();

    evaluate_stage5_gates(
        38,
        19,
        &baseline,
        &post,
        &thresholds,
        &incomplete,
        &mut failures,
        &mut invariants,
    );

    // 5 coverage checks + 1 warning check + 1 RSS delta + 1 FD delta = 8 failures.
    assert_eq!(failures.len(), 8, "expected all 8 gates to fail: {failures:?}");
    assert!(invariants.is_empty());
}

#[test]
fn theme_storm_helpers_rotate_eye_care_and_cover_all_presets_deterministically() {
    assert_eq!(eye_care_for_step(0), "standard");
    assert_eq!(eye_care_for_step(1), "standard");
    assert_eq!(eye_care_for_step(2), "comfort");
    assert_eq!(eye_care_for_step(4), "night_warm");
    assert_eq!(eye_care_for_step(6), "standard");

    let presets = all_presets();
    let base_swaps = presets.len() * 2;
    let mut rng_a = MonkeyRng::new(42);
    for step in 0..base_swaps {
        let (p, dark) = select_theme_swap(presets, step, base_swaps, &mut rng_a);
        assert_eq!(p.id, presets[step / 2].id);
        assert_eq!(dark, step.is_multiple_of(2));
    }

    // Beyond `base_swaps`, selection must be deterministic for identical seeds.
    let mut rng_b = MonkeyRng::new(42);
    let (pa, da) = select_theme_swap(presets, base_swaps, base_swaps, &mut rng_a);
    let (pb, db) = select_theme_swap(presets, base_swaps, base_swaps, &mut rng_b);
    assert_eq!(pa.id, pb.id);
    assert_eq!(da, db);
}
