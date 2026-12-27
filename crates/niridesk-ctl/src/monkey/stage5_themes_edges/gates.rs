//! Coverage accumulator and fail-closed post-storm acceptance gates for Stage 5.
//!
//! Pure, side-effect-free evaluation of:
//! - Canonical matrix coverage (both `RailStyle` slugs, all 4 `DockEdge` slugs, both `UiLocale`
//!   codes, valid `niridesk_design` preset IDs meeting `expected_presets`, and all 3
//!   `CornerProfile` Debug variant names — rejecting missing or unexpected/spoofed members).
//! - Zero GTK/CSS warnings in `post_health`.
//! - Settled RSS delta (`i128` exact subtraction, `<= thresholds.max_rss_delta_kib`) and open FD
//!   delta (`<= thresholds.max_fd_delta`).
//!
//! Does NOT perform IPC I/O or weaken any threshold. Zero-GTK / Zero-`niridesk-sys`.

use std::collections::BTreeSet;

use niridesk_design::{CornerProfile, all_presets};
use niridesk_ipc::{DockEdge, MonkeyProbeReport, RailStyle, UiLocale};

use super::super::types::MonkeyThresholds;

/// Sets of distinct dimensions observed during Stage 5 sub-stages 5A–5C.
#[derive(Debug, Default)]
pub(super) struct Stage5Coverage {
    pub edges_seen: BTreeSet<String>,
    pub rail_styles_seen: BTreeSet<String>,
    pub locales_seen: BTreeSet<String>,
    pub presets_seen: BTreeSet<String>,
    pub profiles_seen: BTreeSet<String>,
}

/// Fail-closed canonical set equality check: rejects both missing required values and
/// unexpected/spoofed extra entries.
fn check_canonical_set(
    label: &str,
    seen: &BTreeSet<String>,
    expected: &BTreeSet<String>,
    failures: &mut Vec<String>,
) {
    let missing: Vec<&str> = expected
        .iter()
        .filter(|item| !seen.contains(*item))
        .map(String::as_str)
        .collect();
    let unexpected: Vec<&str> = seen
        .iter()
        .filter(|item| !expected.contains(*item))
        .map(String::as_str)
        .collect();
    if !missing.is_empty() || !unexpected.is_empty() {
        failures.push(format!(
            "Expected canonical {label} {expected:?}; saw {seen:?} (missing={missing:?}, unexpected={unexpected:?})"
        ));
    }
}

/// Evaluate all Stage 5 coverage, warning, RSS, and FD acceptance gates (fail-closed).
// Retained: pure Stage 5 gate evaluator taking health reports, thresholds, coverage, and outputs.
#[allow(clippy::too_many_arguments)]
pub(super) fn evaluate_stage5_gates(
    cycles: usize,
    expected_presets: usize,
    baseline_health: &MonkeyProbeReport,
    post_health: &MonkeyProbeReport,
    thresholds: &MonkeyThresholds,
    coverage: &Stage5Coverage,
    failures: &mut Vec<String>,
    invariants: &mut Vec<String>,
) {
    // Compute in `i128` so arbitrary `u64` RSS readings (including `u64::MAX`) never wrap to a
    // negative `i64` and silently bypass the leak gate.
    let rss_delta_kib = i128::from(post_health.rss_kib) - i128::from(baseline_health.rss_kib);
    let fd_delta = i64::from(post_health.open_fds) - i64::from(baseline_health.open_fds);

    let expected_rail_styles: BTreeSet<String> = RailStyle::ALL
        .into_iter()
        .map(|style| style.as_slug().to_string())
        .collect();
    check_canonical_set(
        "RailStyles",
        &coverage.rail_styles_seen,
        &expected_rail_styles,
        failures,
    );

    let expected_edges: BTreeSet<String> = DockEdge::ALL
        .into_iter()
        .map(|edge| edge.as_slug().to_string())
        .collect();
    check_canonical_set("DockEdges", &coverage.edges_seen, &expected_edges, failures);

    let expected_locales: BTreeSet<String> = UiLocale::ALL
        .into_iter()
        .map(|locale| locale.as_code().to_string())
        .collect();
    check_canonical_set(
        "locales",
        &coverage.locales_seen,
        &expected_locales,
        failures,
    );

    let canonical_presets: BTreeSet<&str> = all_presets().iter().map(|p| p.id).collect();
    let unexpected_presets: Vec<&str> = coverage
        .presets_seen
        .iter()
        .map(String::as_str)
        .filter(|id| !canonical_presets.contains(id))
        .collect();
    if !unexpected_presets.is_empty() || coverage.presets_seen.len() < expected_presets {
        failures.push(format!(
            "Expected {expected_presets} canonical presets exercised, saw {} ({:?}, unexpected={unexpected_presets:?})",
            coverage.presets_seen.len(),
            coverage.presets_seen
        ));
    }

    // `theme_storm.rs` records `CornerProfile` via `format!("{:?}", preset.corner_profile)`.
    let expected_profiles: BTreeSet<String> = CornerProfile::ALL
        .into_iter()
        .map(|profile| format!("{profile:?}"))
        .collect();
    check_canonical_set(
        "CornerProfiles",
        &coverage.profiles_seen,
        &expected_profiles,
        failures,
    );

    if !post_health.warnings.is_empty() {
        failures.push(format!(
            "Post-theme-storm HealthMetrics contained CSS/GTK warnings: {:?}",
            post_health.warnings
        ));
    }
    if rss_delta_kib > i128::from(thresholds.max_rss_delta_kib) {
        failures.push(format!(
            "Stage 5 RSS delta {:+} KiB exceeded {:+} KiB budget",
            rss_delta_kib, thresholds.max_rss_delta_kib
        ));
    }
    if fd_delta > thresholds.max_fd_delta {
        failures.push(format!(
            "Stage 5 open FD delta {:+} exceeded {:+} FD budget",
            fd_delta, thresholds.max_fd_delta
        ));
    }

    if failures.is_empty() {
        invariants.push(format!(
            "Completed {cycles} hot-swaps across all {} presets × Dark/Light, {} RailStyles × {} DockEdges, {} UiLocales, & {} structural archetypes with 0 GTK CSS warnings, RSS delta={} KiB (<= {:+} KiB), FD delta={:+} (<= {:+})",
            coverage.presets_seen.len(),
            coverage.rail_styles_seen.len(),
            coverage.edges_seen.len(),
            coverage.locales_seen.len(),
            coverage.profiles_seen.len(),
            rss_delta_kib,
            thresholds.max_rss_delta_kib,
            fd_delta,
            thresholds.max_fd_delta,
        ));
    }
}
