//! Coverage accumulator and fail-closed post-storm acceptance gates for Stage 5.
//!
//! Pure, side-effect-free evaluation of:
//! - Matrix coverage (`>= 2` rail styles, `>= 4` dock edges, `>= 2` locales, all presets, `>= 3`
//!   corner profiles).
//! - Zero GTK/CSS warnings in `post_health`.
//! - Settled RSS delta (`<= thresholds.max_rss_delta_kib`) and open FD delta
//!   (`<= thresholds.max_fd_delta`).
//!
//! Does NOT perform IPC I/O or weaken any threshold. Zero-GTK / Zero-`niridesk-sys`.

use std::collections::BTreeSet;

use niridesk_ipc::MonkeyProbeReport;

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
    let rss_delta_kib = (post_health.rss_kib as i64) - (baseline_health.rss_kib as i64);
    let fd_delta = i64::from(post_health.open_fds) - i64::from(baseline_health.open_fds);

    if coverage.rail_styles_seen.len() < 2 {
        failures.push(format!(
            "Expected both RailStyles (floating_islands, unified_spine) exercised, only saw {:?}",
            coverage.rail_styles_seen
        ));
    }
    if coverage.edges_seen.len() < 4 {
        failures.push(format!(
            "Expected all 4 DockEdges exercised, only saw {:?}",
            coverage.edges_seen
        ));
    }
    if coverage.locales_seen.len() < 2 {
        failures.push(format!(
            "Expected both zh_CN & en_US locales exercised, only saw {:?}",
            coverage.locales_seen
        ));
    }
    if coverage.presets_seen.len() < expected_presets {
        failures.push(format!(
            "Expected all {} presets exercised, only saw {} ({:?})",
            expected_presets,
            coverage.presets_seen.len(),
            coverage.presets_seen
        ));
    }
    if coverage.profiles_seen.len() < 3 {
        failures.push(format!(
            "Expected all 3 CornerProfiles exercised, only saw {:?}",
            coverage.profiles_seen
        ));
    }
    if !post_health.warnings.is_empty() {
        failures.push(format!(
            "Post-theme-storm HealthMetrics contained CSS/GTK warnings: {:?}",
            post_health.warnings
        ));
    }
    if rss_delta_kib > thresholds.max_rss_delta_kib {
        failures.push(format!(
            "Stage 5 RSS delta +{} KiB exceeded +{} KiB (+24 MiB) budget",
            rss_delta_kib, thresholds.max_rss_delta_kib
        ));
    }
    if fd_delta > thresholds.max_fd_delta {
        failures.push(format!(
            "Stage 5 open FD delta {:+} exceeded +{} FD budget",
            fd_delta, thresholds.max_fd_delta
        ));
    }

    if failures.is_empty() {
        invariants.push(format!(
            "Completed {cycles} hot-swaps across all {} presets × Dark/Light, {} RailStyles × 4 DockEdges, 2 UiLocales, & {} structural archetypes with 0 GTK CSS warnings, RSS delta={} KiB (<= +24,576 KiB), FD delta={:+} (<= +4)",
            coverage.presets_seen.len(),
            coverage.rail_styles_seen.len(),
            coverage.profiles_seen.len(),
            rss_delta_kib,
            fd_delta
        ));
    }
}
