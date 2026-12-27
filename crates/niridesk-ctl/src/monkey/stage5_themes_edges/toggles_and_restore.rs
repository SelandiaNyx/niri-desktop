//! Stage 5D & teardown: Wave 4-5 direct toggle round-trips, `DesktopMode`, extreme OKLCH
//! clamping probes, and restoration back to `initial_snapshot`.
//!
//! Covers:
//! - `ThemeToggle` and `NightLightToggle` double-toggle round-trip verification.
//! - `DesktopMode` valid slugs (`focus`, `eco`, `undo`) followed by explicit night-light, DND,
//!   idle-inhibit, and perf-mode restoration (safe when the daemon is ephemeral and `undo` is a
//!   disk-free no-op).
//! - Extreme finite `hue_nudge_deg` (`-999.0`, `999.0`) and `chroma_scale` (`-5.0`, `99.0`)
//!   clamping probes verifying zero GTK/CSS warnings.
//! - Final restoration of `rail_style`, `rail_show_telemetry`, `rail_visible`, `rail_edge`,
//!   `locale`, active theme preset, and polarity.
//!
//! Zero-GTK / Zero-`niridesk-sys`. Does NOT run island matrix (5A), locale/theme storms (5B/5C),
//! or RSS/FD gate checks (`gates`).

use niridesk_ipc::{DaemonRequest, DaemonResponse, IpcClient, ShellStateSnapshot};

use super::stage5_pace_delay;
use super::super::helpers::{ensure_rail_visible, fetch_health, fetch_snapshot_timed, timed_call};
use super::super::types::{LatencyTracker, MonkeyConfig, MonkeyHarnessError};

/// Run sub-stage 5D: toggle round-trips, `DesktopMode`, and extreme OKLCH clamping probes.
pub(super) async fn run_wave_4_5_toggles_and_clamping(
    config: &MonkeyConfig,
    client: &mut IpcClient,
    initial_snapshot: &ShellStateSnapshot,
    latency: &mut LatencyTracker,
    failures: &mut Vec<String>,
    invariants: &mut Vec<String>,
) -> Result<(), MonkeyHarnessError> {
    let pre_toggle_snap = fetch_snapshot_timed(client, &config.socket_path, latency).await?;
    let first_theme_resp =
        timed_call(client, &config.socket_path, DaemonRequest::ThemeToggle, latency).await?;
    if let DaemonResponse::Error { code, message } = first_theme_resp {
        failures.push(format!("ThemeToggle #1 failed {code:?}: {message}"));
    } else {
        let mid_snap = fetch_snapshot_timed(client, &config.socket_path, latency).await?;
        if mid_snap.dark_mode == pre_toggle_snap.dark_mode {
            failures.push(format!(
                "ThemeToggle #1 did not flip dark_mode (stayed {})",
                mid_snap.dark_mode
            ));
        }
    }
    let second_theme_resp =
        timed_call(client, &config.socket_path, DaemonRequest::ThemeToggle, latency).await?;
    if let DaemonResponse::Error { code, message } = second_theme_resp {
        failures.push(format!(
            "ThemeToggle #2 (restore) failed {code:?}: {message}"
        ));
    } else {
        let restored_snap = fetch_snapshot_timed(client, &config.socket_path, latency).await?;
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
        latency,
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
        latency,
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
            latency,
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
            latency,
        )
        .await?;
    }
    let post_mode_snap = fetch_snapshot_timed(client, &config.socket_path, latency).await?;
    if post_mode_snap.dnd_enabled != initial_snapshot.dnd_enabled {
        let _ = timed_call(
            client,
            &config.socket_path,
            DaemonRequest::DoNotDisturbToggle,
            latency,
        )
        .await?;
    }
    if post_mode_snap.idle_inhibited != initial_snapshot.idle_inhibited {
        let _ = timed_call(
            client,
            &config.socket_path,
            DaemonRequest::IdleToggle,
            latency,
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
            latency,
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
            latency,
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
    Ok(())
}

/// Asserts a Stage 5 restore IPC call returned `DaemonResponse::Ack`, recording errors.
pub(super) fn check_restore_ack(
    label: &str,
    resp: &DaemonResponse,
    failures: &mut Vec<String>,
) {
    match resp {
        DaemonResponse::Ack { .. } => {}
        DaemonResponse::Error { code, message } => {
            failures.push(format!("Stage 5 restore {label} failed {code:?}: {message}"));
        }
        other => {
            failures.push(format!(
                "Stage 5 restore {label} expected Ack, got {other:?}"
            ));
        }
    }
}

/// Restore original rail style, visibility, dock edge, locale, theme preset, and polarity.
pub(super) async fn restore_initial_stage5_state(
    config: &MonkeyConfig,
    client: &mut IpcClient,
    initial_snapshot: &ShellStateSnapshot,
    latency: &mut LatencyTracker,
    failures: &mut Vec<String>,
) -> Result<(), MonkeyHarnessError> {
    let rail_style_resp = timed_call(
        client,
        &config.socket_path,
        DaemonRequest::SetRailStyle {
            style: initial_snapshot.rail_style,
            show_telemetry: Some(initial_snapshot.rail_show_telemetry),
        },
        latency,
    )
    .await?;
    check_restore_ack("SetRailStyle", &rail_style_resp, failures);
    if let Some(delay) = stage5_pace_delay(config) {
        tokio::time::sleep(delay).await;
    }

    ensure_rail_visible(
        client,
        &config.socket_path,
        initial_snapshot.rail_visible,
        latency,
    )
    .await?;

    let edge_resp = timed_call(
        client,
        &config.socket_path,
        DaemonRequest::SetDockEdge {
            edge: initial_snapshot.rail_edge,
        },
        latency,
    )
    .await?;
    check_restore_ack("SetDockEdge", &edge_resp, failures);
    if let Some(delay) = stage5_pace_delay(config) {
        tokio::time::sleep(delay).await;
    }

    let locale_resp = timed_call(
        client,
        &config.socket_path,
        DaemonRequest::SetLocale {
            locale: initial_snapshot.locale,
        },
        latency,
    )
    .await?;
    check_restore_ack("SetLocale", &locale_resp, failures);

    let theme_resp = timed_call(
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
        latency,
    )
    .await?;
    check_restore_ack("ReloadTheme", &theme_resp, failures);
    if let Some(delay) = stage5_pace_delay(config) {
        tokio::time::sleep(delay).await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_ipc::ErrorCode;

    #[test]
    fn check_restore_ack_accepts_ack_and_records_errors() {
        let mut failures = Vec::new();
        check_restore_ack(
            "SetDockEdge",
            &DaemonResponse::Ack {
                message: "rail_edge=left".to_string(),
            },
            &mut failures,
        );
        assert!(failures.is_empty());

        check_restore_ack(
            "SetLocale",
            &DaemonResponse::Error {
                code: ErrorCode::InternalError,
                message: "boom".to_string(),
            },
            &mut failures,
        );
        check_restore_ack(
            "ReloadTheme",
            &DaemonResponse::Pong {
                pid: 1,
                protocol_version: 1,
                timestamp_ns: 0,
            },
            &mut failures,
        );
        assert_eq!(failures.len(), 2);
        assert!(failures[0].contains("SetLocale"));
        assert!(failures[1].contains("ReloadTheme"));
    }
}
