//! Stage 5 of the Chaos Monkey suite: Spatial Glass v2 Island Matrix, dual-locale switching,
//! and all 19 WCAG AAA presets × Dark/Light (`38` hot-swaps) CSS safety storm.
//!
//! Covers:
//! - 5A: `SetRailStyle(FloatingIslands)` <-> `SetRailStyle(UnifiedSpine)` combined with 4-edge
//!   `SetDockEdge` (`Left -> Right -> Top -> Bottom -> Left`), verifying `snapshot.rail_style`,
//!   `snapshot.rail_edge`, `show_telemetry` live toggling, live `ReloadRailLayout`, `InspectTree.mapped_surfaces` island
//!   namespaces, zero crashes, and zero GTK/CSS warnings.
//! - 5B: Live `SetLocale` (`en_US -> zh_CN`) switching.
//! - 5C: Full 19-preset × Dark/Light (`38 * rounds`) hot-swap storm with RSS/FD/warning gates.
//!
//! Restores `initial_snapshot`'s `rail_visible`, `rail_style`, `rail_show_telemetry`, `rail_edge`,
//! `locale`, theme preset, and polarity before returning.

use std::collections::BTreeSet;
use std::time::Instant;

use niridesk_design::all_presets;
use niridesk_ipc::{
    DaemonRequest, DaemonResponse, DockEdge, IpcClient, MonkeyAction, MonkeyProbeReport, RailStyle,
    ShellStateSnapshot, StudioTab, UiLocale,
};

use super::helpers::{
    close_all_interactive_surfaces, ensure_rail_visible, fetch_health, fetch_snapshot_timed,
    fetch_tree, timed_call, wait_for_reclaim_settled,
};
use super::types::{LatencyTracker, MonkeyConfig, MonkeyHarnessError, MonkeyRng, StageReport};

const FLOATING_CORE_ISLANDS: [&str; 3] = [
    "niridesk-rail",
    "niridesk-rail-center",
    "niridesk-rail-end",
];

const SATELLITE_ISLANDS: [&str; 4] = [
    "niridesk-rail-apps",
    "niridesk-rail-center",
    "niridesk-rail-telemetry",
    "niridesk-rail-end",
];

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

    let mut edges_seen = BTreeSet::new();
    let mut rail_styles_seen = BTreeSet::new();
    let mut locales_seen = BTreeSet::new();
    let mut presets_seen = BTreeSet::new();
    let mut profiles_seen = BTreeSet::new();

    // 5A. Spatial Glass v2 Island Matrix:
    //     Stage 1 randomly dispatches `BarToggle`, so force the rail visible before checking
    //     `mapped_surface_namespaces` across both `RailStyle` modes and all 4 dock edges.
    ensure_rail_visible(client, &config.socket_path, true, &mut latency).await?;

    let edge_sequence = [
        DockEdge::Left,
        DockEdge::Right,
        DockEdge::Top,
        DockEdge::Bottom,
        DockEdge::Left,
    ];
    for target_style in [RailStyle::FloatingIslands, RailStyle::UnifiedSpine] {
        let style_resp = timed_call(
            client,
            &config.socket_path,
            DaemonRequest::SetRailStyle {
                style: target_style,
                show_telemetry: Some(true),
            },
            &mut latency,
        )
        .await?;
        if let DaemonResponse::Error { code, message } = style_resp {
            failures.push(format!(
                "SetRailStyle({target_style:?}) failed {code:?}: {message}"
            ));
        }

        let snap = fetch_snapshot_timed(client, &config.socket_path, &mut latency).await?;
        if snap.rail_style != target_style {
            failures.push(format!(
                "SetRailStyle({target_style:?}) did not update snapshot.rail_style (got {:?})",
                snap.rail_style
            ));
        } else {
            rail_styles_seen.insert(target_style.as_slug().to_string());
        }
        if !snap.rail_show_telemetry {
            failures.push(format!(
                "SetRailStyle({target_style:?}, show_telemetry=Some(true)) left snapshot.rail_show_telemetry=false"
            ));
        }

        let reload_resp = timed_call(
            client,
            &config.socket_path,
            DaemonRequest::ReloadRailLayout,
            &mut latency,
        )
        .await?;
        if let DaemonResponse::Error { code, message } = reload_resp {
            failures.push(format!(
                "ReloadRailLayout under {target_style:?} failed {code:?}: {message}"
            ));
        }
        let reload_tree = fetch_tree(client, &config.socket_path, &mut latency).await?;
        if !reload_tree.ok || !reload_tree.warnings.is_empty() {
            failures.push(format!(
                "ReloadRailLayout under {target_style:?} emitted GTK/CSS warnings: {:?}",
                reload_tree.warnings
            ));
        }
        verify_rail_island_namespaces(
            target_style,
            snap.rail_edge,
            &reload_tree.mapped_surfaces,
            &mut failures,
        );

        for (step_idx, target_edge) in edge_sequence.into_iter().enumerate() {
            let resp = timed_call(
                client,
                &config.socket_path,
                DaemonRequest::SetDockEdge { edge: target_edge },
                &mut latency,
            )
            .await?;
            if let DaemonResponse::Error { code, message } = resp {
                failures.push(format!(
                    "SetDockEdge({target_edge:?}) under {target_style:?} step #{step_idx} failed {code:?}: {message}"
                ));
            }

            let snap = fetch_snapshot_timed(client, &config.socket_path, &mut latency).await?;
            if snap.rail_edge != target_edge {
                failures.push(format!(
                    "SetDockEdge({target_edge:?}) under {target_style:?} step #{step_idx} did not update snapshot.rail_edge (got {:?})",
                    snap.rail_edge
                ));
            } else {
                edges_seen.insert(target_edge.as_slug().to_string());
            }
            if snap.rail_style != target_style {
                failures.push(format!(
                    "SetDockEdge({target_edge:?}) unexpectedly altered snapshot.rail_style from {target_style:?} to {:?}",
                    snap.rail_style
                ));
            }

            let tree = fetch_tree(client, &config.socket_path, &mut latency).await?;
            if !tree.ok || !tree.warnings.is_empty() {
                failures.push(format!(
                    "Island matrix ({target_style:?}, {target_edge:?}) emitted GTK/CSS warnings: {:?}",
                    tree.warnings
                ));
            }
            verify_rail_island_namespaces(
                target_style,
                target_edge,
                &tree.mapped_surfaces,
                &mut failures,
            );
        }
    }

    // Exercise live `show_telemetry` toggle in `FloatingIslands` mode as well (false -> true).
    for desired_telem in [false, true] {
        let resp = timed_call(
            client,
            &config.socket_path,
            DaemonRequest::SetRailStyle {
                style: RailStyle::FloatingIslands,
                show_telemetry: Some(desired_telem),
            },
            &mut latency,
        )
        .await?;
        if let DaemonResponse::Error { code, message } = resp {
            failures.push(format!(
                "SetRailStyle(FloatingIslands, show_telemetry={desired_telem}) failed {code:?}: {message}"
            ));
        }
        let snap = fetch_snapshot_timed(client, &config.socket_path, &mut latency).await?;
        if snap.rail_show_telemetry != desired_telem {
            failures.push(format!(
                "SetRailStyle(FloatingIslands, show_telemetry={desired_telem}) did not update snapshot.rail_show_telemetry (got {})",
                snap.rail_show_telemetry
            ));
        }
    }
    invariants.push(
        "Cycled Spatial Glass v2 RailStyle matrix (FloatingIslands <-> UnifiedSpine × Left -> Right -> Top -> Bottom -> Left + telemetry toggle + ReloadRailLayout) with verified rail_style, rail_edge, mapped_surface_namespaces, and 0 GTK/CSS warnings"
            .to_string(),
    );

    // 5B. Live Dual-Locale Cycle: EnUs -> ZhCn
    for target_locale in [UiLocale::EnUs, UiLocale::ZhCn] {
        let resp = timed_call(
            client,
            &config.socket_path,
            DaemonRequest::SetLocale {
                locale: target_locale,
            },
            &mut latency,
        )
        .await?;
        if let DaemonResponse::Error { code, message } = resp {
            failures.push(format!(
                "SetLocale({target_locale}) failed {code:?}: {message}"
            ));
        }

        let snap = fetch_snapshot_timed(client, &config.socket_path, &mut latency).await?;
        if snap.locale != target_locale {
            failures.push(format!(
                "SetLocale({target_locale}) did not update snapshot.locale (got {})",
                snap.locale
            ));
        } else {
            locales_seen.insert(target_locale.as_code().to_string());
        }

        let health = fetch_health(client, &config.socket_path).await?;
        if !health.ok || !health.warnings.is_empty() {
            failures.push(format!(
                "SetLocale({target_locale}) emitted GTK/CSS warnings: {:?}",
                health.warnings
            ));
        }
    }
    invariants.push(
        "Cycled SetLocale across en_US -> zh_CN with verified snapshot.locale updates and 0 GTK/CSS warnings"
            .to_string(),
    );

    // Keep Studio & QuickDeck open during parts of the 38-swap storm so active widgets re-style live.
    let _ = timed_call(
        client,
        &config.socket_path,
        DaemonRequest::Studio(Some(StudioTab::Appearance)),
        &mut latency,
    )
    .await?;

    // 5C. All 19 Presets × Dark/Light (`38` deterministic swaps + additional rounds if `rounds > 1`)
    for step in 0..cycles {
        let (preset, dark) = if step < base_swaps {
            let p = &presets[step / 2];
            let dark = step % 2 == 0;
            (p, dark)
        } else {
            let p = rng.choose(presets);
            let dark = rng.range_u64(2) == 0;
            (p, dark)
        };

        presets_seen.insert(preset.id.to_string());
        profiles_seen.insert(format!("{:?}", preset.corner_profile));

        let req = if step % 2 == 0 {
            DaemonRequest::MonkeyProbe(MonkeyAction::ThemeCycleStep {
                preset_id: preset.id.to_string(),
                dark,
            })
        } else {
            let eye_care = match (step / 2) % 3 {
                0 => Some("standard".to_string()),
                1 => Some("comfort".to_string()),
                _ => Some("night_warm".to_string()),
            };
            DaemonRequest::ReloadTheme {
                preset: Some(preset.id.to_string()),
                dark: Some(dark),
                eye_care,
                corner_profile: Some(preset.corner_profile.as_str().to_string()),
                rail_edge: None,
                locale: None,
                opacity_override: Some(0.95),
                font_scale: Some(1.0),
                reduced_motion: None,
                clear_opacity_override: false,
                dynamic_palette: None,
                wallpaper_seed: None,
                dynamic_variant: None,
                optical_frost_ring: None,
                hue_nudge_deg: None,
                chroma_scale: None,
            }
        };

        let resp = timed_call(client, &config.socket_path, req, &mut latency).await?;
        match resp {
            DaemonResponse::MonkeyReport(rep) => {
                if !rep.ok {
                    failures.push(format!(
                        "ThemeCycleStep #{step} ({}, dark={dark}) returned ok=false",
                        preset.id
                    ));
                }
                if !rep.warnings.is_empty() {
                    failures.push(format!(
                        "GTK CSS warning during ThemeCycleStep #{step} ({}, dark={dark}): {:?}",
                        preset.id, rep.warnings
                    ));
                }
            }
            DaemonResponse::Error { code, message } => {
                failures.push(format!(
                    "Theme hot-swap #{step} ({}, dark={dark}) failed {code:?}: {message}",
                    preset.id
                ));
            }
            _ => {}
        }

        if step == cycles / 2 {
            let _ = timed_call(
                client,
                &config.socket_path,
                DaemonRequest::QuickDeck,
                &mut latency,
            )
            .await?;
        }
    }

    // 5D. Wave 4-5 direct toggle, DesktopMode (`focus`/`eco`/`undo`), and extreme hue/chroma
    //     clamping probes (with full restoration back to `initial_snapshot`).
    let pre_toggle_snap = fetch_snapshot_timed(client, &config.socket_path, &mut latency).await?;
    let first_theme_resp =
        timed_call(client, &config.socket_path, DaemonRequest::ThemeToggle, &mut latency).await?;
    if let DaemonResponse::Error { code, message } = first_theme_resp {
        failures.push(format!("ThemeToggle #1 failed {code:?}: {message}"));
    } else {
        let mid_snap = fetch_snapshot_timed(client, &config.socket_path, &mut latency).await?;
        if mid_snap.dark_mode == pre_toggle_snap.dark_mode {
            failures.push(format!(
                "ThemeToggle #1 did not flip dark_mode (stayed {})",
                mid_snap.dark_mode
            ));
        }
    }
    let second_theme_resp =
        timed_call(client, &config.socket_path, DaemonRequest::ThemeToggle, &mut latency).await?;
    if let DaemonResponse::Error { code, message } = second_theme_resp {
        failures.push(format!("ThemeToggle #2 (restore) failed {code:?}: {message}"));
    } else {
        let restored_snap = fetch_snapshot_timed(client, &config.socket_path, &mut latency).await?;
        if restored_snap.dark_mode != pre_toggle_snap.dark_mode {
            failures.push(format!(
                "ThemeToggle #2 did not restore dark_mode to {} (got {})",
                pre_toggle_snap.dark_mode, restored_snap.dark_mode
            ));
        }
    }

    let nl_first = timed_call(
        client,
        &config.socket_path,
        DaemonRequest::NightLightToggle,
        &mut latency,
    )
    .await?;
    let nl_first_state = match nl_first {
        DaemonResponse::Ack { ref message } if message.starts_with("night_light=") => {
            Some(message.starts_with("night_light=true"))
        }
        other => {
            failures.push(format!(
                "NightLightToggle #1 returned unexpected response: {other:?}"
            ));
            None
        }
    };
    let nl_second = timed_call(
        client,
        &config.socket_path,
        DaemonRequest::NightLightToggle,
        &mut latency,
    )
    .await?;
    match (nl_first_state, nl_second) {
        (Some(first_on), DaemonResponse::Ack { ref message })
            if message.starts_with("night_light=") =>
        {
            let second_on = message.starts_with("night_light=true");
            if second_on == first_on {
                failures.push(format!(
                    "NightLightToggle #2 did not flip/restore night_light (both {first_on})"
                ));
            }
        }
        (_, other) => {
            failures.push(format!(
                "NightLightToggle #2 (restore) returned unexpected response: {other:?}"
            ));
        }
    }

    let initial_nl_enabled = nl_first_state.map(|first_on| !first_on);
    for mode_slug in ["focus", "eco", "undo"] {
        let resp = timed_call(
            client,
            &config.socket_path,
            DaemonRequest::DesktopMode {
                action: mode_slug.to_string(),
            },
            &mut latency,
        )
        .await?;
        match resp {
            DaemonResponse::Ack { .. } => {}
            other => failures.push(format!(
                "Valid DesktopMode('{mode_slug}') expected Ack, got {other:?}"
            )),
        }
    }

    // Restore night light, DND, perf, and idle state cleanly in case the daemon is ephemeral
    // (where DesktopMode undo is intentionally a disk-free no-op).
    if let Some(was_nl_on) = initial_nl_enabled {
        let _ = timed_call(
            client,
            &config.socket_path,
            DaemonRequest::SetNightLight {
                enabled: was_nl_on,
                kelvin: None,
            },
            &mut latency,
        )
        .await?;
    }
    let post_mode_snap = fetch_snapshot_timed(client, &config.socket_path, &mut latency).await?;
    if post_mode_snap.dnd_enabled != initial_snapshot.dnd_enabled {
        let _ = timed_call(
            client,
            &config.socket_path,
            DaemonRequest::DoNotDisturbToggle,
            &mut latency,
        )
        .await?;
    }
    if post_mode_snap.idle_inhibited != initial_snapshot.idle_inhibited {
        let _ = timed_call(
            client,
            &config.socket_path,
            DaemonRequest::IdleToggle,
            &mut latency,
        )
        .await?;
    }
    if post_mode_snap.perf_mode != initial_snapshot.perf_mode
        || post_mode_snap.perf_auto != initial_snapshot.perf_auto
    {
        let _ = timed_call(
            client,
            &config.socket_path,
            DaemonRequest::PerfSet {
                mode: initial_snapshot.perf_mode,
                auto_enabled: Some(initial_snapshot.perf_auto),
            },
            &mut latency,
        )
        .await?;
    }

    // Extreme finite (NaN-free) OKLCH hue/chroma clamping probe: must succeed with 0 GTK warnings.
    for (hue_nudge, chroma_scale) in [(-999.0_f32, -5.0_f32), (999.0_f32, 99.0_f32)] {
        let resp = timed_call(
            client,
            &config.socket_path,
            DaemonRequest::ReloadTheme {
                preset: Some(initial_snapshot.active_theme_preset.clone()),
                dark: Some(initial_snapshot.dark_mode),
                eye_care: Some("comfort".to_string()),
                corner_profile: None,
                rail_edge: None,
                locale: None,
                opacity_override: None,
                font_scale: None,
                reduced_motion: None,
                clear_opacity_override: false,
                dynamic_palette: None,
                wallpaper_seed: None,
                dynamic_variant: None,
                optical_frost_ring: None,
                hue_nudge_deg: Some(hue_nudge),
                chroma_scale: Some(chroma_scale),
            },
            &mut latency,
        )
        .await?;
        if let DaemonResponse::Error { code, message } = resp {
            failures.push(format!(
                "Extreme ReloadTheme(hue={hue_nudge}, chroma={chroma_scale}) failed {code:?}: {message}"
            ));
        }
        let health = fetch_health(client, &config.socket_path).await?;
        if !health.ok || !health.warnings.is_empty() {
            failures.push(format!(
                "Extreme ReloadTheme(hue={hue_nudge}, chroma={chroma_scale}) emitted GTK/CSS warnings: {:?}",
                health.warnings
            ));
        }
    }
    invariants.push(
        "Verified ThemeToggle & NightLightToggle round-trip restoration, DesktopMode(focus|eco|undo), and extreme hue_nudge_deg (-999/999) + chroma_scale (-5/99) ReloadTheme clamping with 0 GTK CSS warnings"
            .to_string(),
    );

    // Restore original rail style, visibility, dock edge, locale, theme preset, and polarity cleanly.
    let _ = timed_call(
        client,
        &config.socket_path,
        DaemonRequest::SetRailStyle {
            style: initial_snapshot.rail_style,
            show_telemetry: Some(initial_snapshot.rail_show_telemetry),
        },
        &mut latency,
    )
    .await?;
    ensure_rail_visible(
        client,
        &config.socket_path,
        initial_snapshot.rail_visible,
        &mut latency,
    )
    .await?;
    let _ = timed_call(
        client,
        &config.socket_path,
        DaemonRequest::SetDockEdge {
            edge: initial_snapshot.rail_edge,
        },
        &mut latency,
    )
    .await?;
    let _ = timed_call(
        client,
        &config.socket_path,
        DaemonRequest::SetLocale {
            locale: initial_snapshot.locale,
        },
        &mut latency,
    )
    .await?;
    let _ = timed_call(
        client,
        &config.socket_path,
        DaemonRequest::ReloadTheme {
            preset: Some(initial_snapshot.active_theme_preset.clone()),
            dark: Some(initial_snapshot.dark_mode),
            eye_care: Some("comfort".to_string()),
            corner_profile: None,
            rail_edge: Some(initial_snapshot.rail_edge),
            locale: Some(initial_snapshot.locale),
            opacity_override: None,
            font_scale: None,
            reduced_motion: None,
            clear_opacity_override: true,
            dynamic_palette: None,
            wallpaper_seed: None,
            dynamic_variant: None,
            optical_frost_ring: None,
            hue_nudge_deg: None,
            chroma_scale: None,
        },
        &mut latency,
    )
    .await?;

    close_all_interactive_surfaces(client, &config.socket_path).await?;
    let post_health =
        wait_for_reclaim_settled(client, &config.socket_path, config.reclaim_settle_ms).await?;
    let rss_delta_kib = (post_health.rss_kib as i64) - (baseline_health.rss_kib as i64);
    let fd_delta = i64::from(post_health.open_fds) - i64::from(baseline_health.open_fds);

    if rail_styles_seen.len() < 2 {
        failures.push(format!(
            "Expected both RailStyles (floating_islands, unified_spine) exercised, only saw {:?}",
            rail_styles_seen
        ));
    }
    if edges_seen.len() < 4 {
        failures.push(format!(
            "Expected all 4 DockEdges exercised, only saw {:?}",
            edges_seen
        ));
    }
    if locales_seen.len() < 2 {
        failures.push(format!(
            "Expected both zh_CN & en_US locales exercised, only saw {:?}",
            locales_seen
        ));
    }
    if presets_seen.len() < presets.len() {
        failures.push(format!(
            "Expected all {} presets exercised, only saw {} ({:?})",
            presets.len(),
            presets_seen.len(),
            presets_seen
        ));
    }
    if profiles_seen.len() < 3 {
        failures.push(format!(
            "Expected all 3 CornerProfiles exercised, only saw {:?}",
            profiles_seen
        ));
    }
    if !post_health.warnings.is_empty() {
        failures.push(format!(
            "Post-theme-storm HealthMetrics contained CSS/GTK warnings: {:?}",
            post_health.warnings
        ));
    }
    if rss_delta_kib > config.thresholds.max_rss_delta_kib {
        failures.push(format!(
            "Stage 5 RSS delta +{} KiB exceeded +{} KiB (+24 MiB) budget",
            rss_delta_kib, config.thresholds.max_rss_delta_kib
        ));
    }
    if fd_delta > config.thresholds.max_fd_delta {
        failures.push(format!(
            "Stage 5 open FD delta {:+} exceeded +{} FD budget",
            fd_delta, config.thresholds.max_fd_delta
        ));
    }

    if failures.is_empty() {
        invariants.push(format!(
            "Completed {cycles} hot-swaps across all {} presets × Dark/Light, {} RailStyles × 4 DockEdges, 2 UiLocales, & {} structural archetypes with 0 GTK CSS warnings, RSS delta={} KiB (<= +24,576 KiB), FD delta={:+} (<= +4)",
            presets_seen.len(),
            rail_styles_seen.len(),
            profiles_seen.len(),
            rss_delta_kib,
            fd_delta
        ));
    }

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
        edges_seen: edges_seen.into_iter().collect(),
        rail_styles_seen: rail_styles_seen.into_iter().collect(),
        locales_seen: locales_seen.into_iter().collect(),
        presets_seen: presets_seen.into_iter().collect(),
        profiles_seen: profiles_seen.into_iter().collect(),
    })
}

/// Assert `mapped_surface_namespaces` matches the Spatial Glass v2 contract for `style`.
///
/// In `FloatingIslands`, `apps` and `telemetry` are elastic (only mapped when windows or
/// telemetry/tray items exist), so we strictly assert the three always-mapped core islands.
/// In `UnifiedSpine`, all four satellite island windows MUST be absent.
fn verify_rail_island_namespaces(
    style: RailStyle,
    edge: DockEdge,
    mapped_surfaces: &[String],
    failures: &mut Vec<String>,
) {
    match style {
        RailStyle::FloatingIslands => {
            for required in FLOATING_CORE_ISLANDS {
                if !mapped_surfaces.iter().any(|s| s == required) {
                    failures.push(format!(
                        "Island matrix ({style:?}, {edge:?}): missing core island '{required}' in mapped_surfaces {mapped_surfaces:?}"
                    ));
                }
            }
        }
        RailStyle::UnifiedSpine => {
            if !mapped_surfaces.iter().any(|s| s == "niridesk-rail") {
                failures.push(format!(
                    "Island matrix ({style:?}, {edge:?}): missing primary 'niridesk-rail' in mapped_surfaces {mapped_surfaces:?}"
                ));
            }
            for forbidden in SATELLITE_ISLANDS {
                if mapped_surfaces.iter().any(|s| s == forbidden) {
                    failures.push(format!(
                        "Island matrix ({style:?}, {edge:?}): satellite island '{forbidden}' remained mapped in UnifiedSpine {mapped_surfaces:?}"
                    ));
                }
            }
        }
    }
}
