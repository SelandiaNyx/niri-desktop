//! Stage 5A: Spatial Glass v2 `RailStyle` × 4-edge `DockEdge` matrix and island namespace checks.
//!
//! Exercises `FloatingIslands` and `UnifiedSpine` across `Left -> Right -> Top -> Bottom -> Left`,
//! live `ReloadRailLayout`, and `show_telemetry` toggling (`false -> true`), verifying
//! `snapshot.rail_style`, `snapshot.rail_edge`, `snapshot.rail_show_telemetry`, zero GTK/CSS
//! warnings, and exact `InspectTree.mapped_surfaces` island contracts.
//!
//! Does NOT touch locale, theme presets, or `initial_snapshot` restoration (owned by siblings).
//! Zero-GTK / Zero-`niridesk-sys`: pure IPC probing and namespace validation.

use niridesk_ipc::{DaemonRequest, DaemonResponse, DockEdge, IpcClient, RailStyle};

use super::gates::Stage5Coverage;
use super::stage5_pace_delay;
use super::super::helpers::{ensure_rail_visible, fetch_snapshot_timed, fetch_tree, timed_call};
use super::super::types::{LatencyTracker, MonkeyConfig, MonkeyHarnessError};

pub(super) const FLOATING_CORE_ISLANDS: [&str; 3] = [
    "niridesk-rail",
    "niridesk-rail-center",
    "niridesk-rail-end",
];

pub(super) const SATELLITE_ISLANDS: [&str; 4] = [
    "niridesk-rail-apps",
    "niridesk-rail-center",
    "niridesk-rail-telemetry",
    "niridesk-rail-end",
];

const EDGE_SEQUENCE: [DockEdge; 5] = [
    DockEdge::Left,
    DockEdge::Right,
    DockEdge::Top,
    DockEdge::Bottom,
    DockEdge::Left,
];

/// Run sub-stage 5A across both `RailStyle` modes, all 4 `DockEdge`s, reload, and telemetry toggle.
pub(super) async fn run_island_matrix(
    config: &MonkeyConfig,
    client: &mut IpcClient,
    latency: &mut LatencyTracker,
    coverage: &mut Stage5Coverage,
    failures: &mut Vec<String>,
    invariants: &mut Vec<String>,
) -> Result<(), MonkeyHarnessError> {
    // Stage 1 randomly dispatches `BarToggle`, so force the rail visible before checking
    // `mapped_surface_namespaces` across both `RailStyle` modes and all 4 dock edges.
    ensure_rail_visible(client, &config.socket_path, true, latency).await?;

    for target_style in [RailStyle::FloatingIslands, RailStyle::UnifiedSpine] {
        let style_resp = timed_call(
            client,
            &config.socket_path,
            DaemonRequest::SetRailStyle {
                style: target_style,
                show_telemetry: Some(true),
            },
            latency,
        )
        .await?;
        if let DaemonResponse::Error { code, message } = style_resp {
            failures.push(format!(
                "SetRailStyle({target_style:?}) failed {code:?}: {message}"
            ));
        }
        if let Some(delay) = stage5_pace_delay(config) {
            tokio::time::sleep(delay).await;
        }

        let snap = fetch_snapshot_timed(client, &config.socket_path, latency).await?;
        if snap.rail_style != target_style {
            failures.push(format!(
                "SetRailStyle({target_style:?}) did not update snapshot.rail_style (got {:?})",
                snap.rail_style
            ));
        } else {
            coverage
                .rail_styles_seen
                .insert(target_style.as_slug().to_string());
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
            latency,
        )
        .await?;
        if let DaemonResponse::Error { code, message } = reload_resp {
            failures.push(format!(
                "ReloadRailLayout under {target_style:?} failed {code:?}: {message}"
            ));
        }
        if let Some(delay) = stage5_pace_delay(config) {
            tokio::time::sleep(delay).await;
        }
        let reload_tree = fetch_tree(client, &config.socket_path, latency).await?;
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
            failures,
        );

        for (step_idx, target_edge) in EDGE_SEQUENCE.into_iter().enumerate() {
            let resp = timed_call(
                client,
                &config.socket_path,
                DaemonRequest::SetDockEdge { edge: target_edge },
                latency,
            )
            .await?;
            if let DaemonResponse::Error { code, message } = resp {
                failures.push(format!(
                    "SetDockEdge({target_edge:?}) under {target_style:?} step #{step_idx} failed {code:?}: {message}"
                ));
            }
            if let Some(delay) = stage5_pace_delay(config) {
                tokio::time::sleep(delay).await;
            }

            let snap = fetch_snapshot_timed(client, &config.socket_path, latency).await?;
            if snap.rail_edge != target_edge {
                failures.push(format!(
                    "SetDockEdge({target_edge:?}) under {target_style:?} step #{step_idx} did not update snapshot.rail_edge (got {:?})",
                    snap.rail_edge
                ));
            } else {
                coverage
                    .edges_seen
                    .insert(target_edge.as_slug().to_string());
            }
            if snap.rail_style != target_style {
                failures.push(format!(
                    "SetDockEdge({target_edge:?}) unexpectedly altered snapshot.rail_style from {target_style:?} to {:?}",
                    snap.rail_style
                ));
            }

            let tree = fetch_tree(client, &config.socket_path, latency).await?;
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
                failures,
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
            latency,
        )
        .await?;
        if let DaemonResponse::Error { code, message } = resp {
            failures.push(format!(
                "SetRailStyle(FloatingIslands, show_telemetry={desired_telem}) failed {code:?}: {message}"
            ));
        }
        if let Some(delay) = stage5_pace_delay(config) {
            tokio::time::sleep(delay).await;
        }
        let snap = fetch_snapshot_timed(client, &config.socket_path, latency).await?;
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
    Ok(())
}

/// Assert `mapped_surface_namespaces` matches the Spatial Glass v2 contract for `style`.
///
/// In `FloatingIslands`, `apps` and `telemetry` are elastic (only mapped when windows or
/// telemetry/tray items exist), so we strictly assert the three always-mapped core islands.
/// In `UnifiedSpine`, all four satellite island windows MUST be absent.
pub(super) fn verify_rail_island_namespaces(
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
