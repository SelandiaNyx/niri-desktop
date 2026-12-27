//! Stage 5B & 5C: live dual-locale cycle (`en_US -> zh_CN`) and 19-preset × Dark/Light
//! CSS hot-swap storm.
//!
//! Opens `Studio(Appearance)` (and toggles `QuickDeck` mid-storm) so active widgets re-style live
//! across alternating `MonkeyAction::ThemeCycleStep` and `DaemonRequest::ReloadTheme` requests
//! with rotating eye-care modes (`standard`, `comfort`, `night_warm`).
//!
//! Does NOT own island matrix checks (5A), Wave 4-5 toggles/restoration (5D), or post-storm
//! RSS/FD gating (`gates`). Zero-GTK / Zero-`niridesk-sys`.

use niridesk_design::DesignPreset;
use niridesk_ipc::{DaemonRequest, DaemonResponse, IpcClient, MonkeyAction, StudioTab, UiLocale};

use super::gates::Stage5Coverage;
use super::stage5_pace_delay;
use super::super::helpers::{fetch_health, fetch_snapshot_timed, timed_call};
use super::super::types::{LatencyTracker, MonkeyConfig, MonkeyHarnessError, MonkeyRng};

/// Return the rotating eye-care slug for a hot-swap storm `step`.
pub(super) fn eye_care_for_step(step: usize) -> &'static str {
    match (step / 2) % 3 {
        0 => "standard",
        1 => "comfort",
        _ => "night_warm",
    }
}

/// Select the `(preset, dark)` pair for a hot-swap storm `step`.
///
/// The first `base_swaps` steps deterministically cover every preset in both Dark and Light modes;
/// subsequent steps (when `rounds > 1`) sample deterministically from `rng`.
pub(super) fn select_theme_swap<'a>(
    presets: &'a [DesignPreset],
    step: usize,
    base_swaps: usize,
    rng: &mut MonkeyRng,
) -> (&'a DesignPreset, bool) {
    if step < base_swaps {
        (&presets[step / 2], step.is_multiple_of(2))
    } else {
        (rng.choose(presets), rng.range_u64(2) == 0)
    }
}

/// Run sub-stage 5B: live `SetLocale` switching across `en_US -> zh_CN`.
pub(super) async fn run_locale_cycle(
    config: &MonkeyConfig,
    client: &mut IpcClient,
    latency: &mut LatencyTracker,
    coverage: &mut Stage5Coverage,
    failures: &mut Vec<String>,
    invariants: &mut Vec<String>,
) -> Result<(), MonkeyHarnessError> {
    for target_locale in [UiLocale::EnUs, UiLocale::ZhCn] {
        let resp = timed_call(
            client,
            &config.socket_path,
            DaemonRequest::SetLocale {
                locale: target_locale,
            },
            latency,
        )
        .await?;
        if let DaemonResponse::Error { code, message } = resp {
            failures.push(format!(
                "SetLocale({target_locale}) failed {code:?}: {message}"
            ));
        }

        let snap = fetch_snapshot_timed(client, &config.socket_path, latency).await?;
        if snap.locale != target_locale {
            failures.push(format!(
                "SetLocale({target_locale}) did not update snapshot.locale (got {})",
                snap.locale
            ));
        } else {
            coverage
                .locales_seen
                .insert(target_locale.as_code().to_string());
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
    Ok(())
}

/// Run sub-stage 5C: all 19 presets × Dark/Light (`38` swaps + extra rounds if `rounds > 1`).
// Retained: internal Stage 5C helper passing borrowed storm loop state and accumulators.
#[allow(clippy::too_many_arguments)]
pub(super) async fn run_theme_preset_storm(
    config: &MonkeyConfig,
    client: &mut IpcClient,
    rng: &mut MonkeyRng,
    presets: &[DesignPreset],
    base_swaps: usize,
    cycles: usize,
    latency: &mut LatencyTracker,
    coverage: &mut Stage5Coverage,
    failures: &mut Vec<String>,
) -> Result<(), MonkeyHarnessError> {
    // Keep Studio & QuickDeck open during parts of the 38-swap storm so active widgets re-style live.
    let _ = timed_call(
        client,
        &config.socket_path,
        DaemonRequest::Studio(Some(StudioTab::Appearance)),
        latency,
    )
    .await?;

    for step in 0..cycles {
        let (preset, dark) = select_theme_swap(presets, step, base_swaps, rng);

        coverage.presets_seen.insert(preset.id.to_string());
        coverage
            .profiles_seen
            .insert(format!("{:?}", preset.corner_profile));

        let req = if step.is_multiple_of(2) {
            DaemonRequest::MonkeyProbe(MonkeyAction::ThemeCycleStep {
                preset_id: preset.id.to_string(),
                dark,
            })
        } else {
            DaemonRequest::ReloadTheme {
                preset: Some(preset.id.to_string()),
                dark: Some(dark),
                eye_care: Some(eye_care_for_step(step).to_string()),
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

        let resp = timed_call(client, &config.socket_path, req, latency).await?;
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
            let _ = timed_call(client, &config.socket_path, DaemonRequest::QuickDeck, latency)
                .await?;
        }
        if let Some(delay) = stage5_pace_delay(config) {
            tokio::time::sleep(delay).await;
        }
    }

    Ok(())
}
