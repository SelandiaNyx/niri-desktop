//! Stage 5 of the Chaos Monkey suite: Spatial Glass v2 Island Matrix, dual-locale switching,
//! and all 19 WCAG AAA presets × Dark/Light (`38` hot-swaps) CSS safety storm.
//!
//! Submodules:
//! - [`island_matrix`] (5A): `RailStyle` × 4-edge `DockEdge` matrix, telemetry toggle,
//!   `ReloadRailLayout`, and `mapped_surfaces` namespace assertions.
//! - [`theme_storm`] (5B & 5C): live `SetLocale` (`en_US -> zh_CN`) cycle and full 19-preset ×
//!   Dark/Light (`38 * rounds`) CSS hot-swap storm.
//! - [`toggles_and_restore`] (5D + teardown): `ThemeToggle`/`NightLightToggle` round-trips,
//!   `DesktopMode(focus|eco|undo)`, extreme OKLCH clamping probes, and initial-state restoration.
//! - [`gates`]: fail-closed coverage, warning, RSS delta, and FD delta gate evaluation.
//!
//! Does NOT link GTK or `niridesk-sys`; communicates exclusively over `niridesk-ipc`.
//! Restores `initial_snapshot`'s `rail_visible`, `rail_style`, `rail_show_telemetry`, `rail_edge`,
//! `locale`, theme preset, and polarity before returning.

mod gates;
mod island_matrix;
mod theme_storm;
mod toggles_and_restore;

#[cfg(test)]
mod tests;

use std::time::Instant;

use niridesk_design::all_presets;
use niridesk_ipc::{IpcClient, MonkeyProbeReport, ShellStateSnapshot};

use self::gates::{evaluate_stage5_gates, Stage5Coverage};
use self::island_matrix::run_island_matrix;
use self::theme_storm::{run_locale_cycle, run_theme_preset_storm};
use self::toggles_and_restore::{restore_initial_stage5_state, run_wave_4_5_toggles_and_clamping};
use super::helpers::{close_all_interactive_surfaces, wait_for_reclaim_settled};
use super::types::{LatencyTracker, MonkeyConfig, MonkeyHarnessError, MonkeyRng, StageReport};

pub(super) struct Stage5Outcome {
    pub report: StageReport,
    pub latency: LatencyTracker,
    pub edges_seen: Vec<String>,
    pub rail_styles_seen: Vec<String>,
    pub locales_seen: Vec<String>,
    pub presets_seen: Vec<String>,
    pub profiles_seen: Vec<String>,
}

pub(super) async fn run_stage_5_theme_dock_locale_storm(
    config: &MonkeyConfig,
    client: &mut IpcClient,
    rng: &mut MonkeyRng,
    initial_snapshot: &ShellStateSnapshot,
    baseline_health: &MonkeyProbeReport,
) -> Result<Stage5Outcome, MonkeyHarnessError> {
    let started = Instant::now();
    let presets = all_presets();
    let base_swaps = presets.len() * 2; // 19 presets × Dark/Light = 38 swaps
    let cycles = base_swaps * (config.rounds as usize);
    let mut latency = LatencyTracker::with_capacity(cycles * 2 + 96);
    let mut failures = Vec::new();
    let mut invariants = Vec::new();
    let mut coverage = Stage5Coverage::default();

    // 5A. Spatial Glass v2 Island Matrix (`FloatingIslands` <-> `UnifiedSpine` × 4 dock edges).
    run_island_matrix(
        config,
        client,
        &mut latency,
        &mut coverage,
        &mut failures,
        &mut invariants,
    )
    .await?;

    // 5B. Live Dual-Locale Cycle: EnUs -> ZhCn.
    run_locale_cycle(
        config,
        client,
        &mut latency,
        &mut coverage,
        &mut failures,
        &mut invariants,
    )
    .await?;

    // 5C. All 19 Presets × Dark/Light (`38` deterministic swaps + additional rounds if `rounds > 1`).
    run_theme_preset_storm(
        config,
        client,
        rng,
        presets,
        base_swaps,
        cycles,
        &mut latency,
        &mut coverage,
        &mut failures,
    )
    .await?;

    // 5D. Wave 4-5 direct toggles, DesktopMode (`focus`/`eco`/`undo`), and extreme hue/chroma probes.
    run_wave_4_5_toggles_and_clamping(
        config,
        client,
        initial_snapshot,
        &mut latency,
        &mut failures,
        &mut invariants,
    )
    .await?;

    // Restore original rail style, visibility, dock edge, locale, theme preset, and polarity cleanly.
    restore_initial_stage5_state(config, client, initial_snapshot, &mut latency).await?;

    close_all_interactive_surfaces(client, &config.socket_path).await?;
    let post_health =
        wait_for_reclaim_settled(client, &config.socket_path, config.reclaim_settle_ms).await?;

    evaluate_stage5_gates(
        cycles,
        presets.len(),
        baseline_health,
        &post_health,
        &config.thresholds,
        &coverage,
        &mut failures,
        &mut invariants,
    );

    let summary = latency.summarize();
    let report = StageReport {
        stage_number: 5,
        name: "Spatial Glass v2 Island Matrix, Dual-Locale & 36-Variant Theme Storm".to_string(),
        passed: failures.is_empty(),
        operations: summary.count,
        duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        latency: summary,
        invariants_verified: invariants,
        failures,
    };

    Ok(Stage5Outcome {
        report,
        latency,
        edges_seen: coverage.edges_seen.into_iter().collect(),
        rail_styles_seen: coverage.rail_styles_seen.into_iter().collect(),
        locales_seen: coverage.locales_seen.into_iter().collect(),
        presets_seen: coverage.presets_seen.into_iter().collect(),
        profiles_seen: coverage.profiles_seen.into_iter().collect(),
    })
}
