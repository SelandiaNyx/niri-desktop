//! Stage 2A & 2C: `InspectTree` open/close geometry checks and randomized input fuzz loop.
//!
//! Covers:
//! - 2A: Verifying every interactive probe surface appears in `InspectTree.mapped_surfaces` with
//!   non-zero `widget_count` on open and cleanly unmaps on close.
//! - 2C: Running `260 * rounds` deterministic-RNG `SyntheticKey`, `SyntheticPointer`, and
//!   `RapidSurfaceToggle` probes (mirroring to Wayland virtual input when connected) and
//!   restoring `dnd_enabled` if a synthetic `d` press on Notifications toggled it.
//!
//! Does NOT own the real Wayland keyboard gate (`wayland_gate.rs`) or OSD focus checks (`osd_focus.rs`).

use niridesk_ipc::{
    DaemonRequest, DaemonResponse, IpcClient, MonkeyAction, ShellSurface, StudioTab, SurfaceAction,
};

use crate::wayland_input::{WaylandVirtualInput, gdk_keyval_to_evdev};

use super::super::helpers::{fetch_snapshot, fetch_tree, timed_call};
use super::super::stage1_surfaces::random_interactive_surface;
use super::super::types::{LatencyTracker, MonkeyConfig, MonkeyHarnessError, MonkeyRng};

/// GDK keyvals sampled during Phase 2C (navigation, editing, ASCII, and CJK codepoints).
pub(super) const KEYVALS: [u32; 16] = [
    0xff1b, // Escape
    0xff0d, // Return
    0xff09, // Tab
    0xfe20, // ISO_Left_Tab
    0xff08, // BackSpace
    0xff51, // Left
    0xff52, // Up
    0xff53, // Right
    0xff54, // Down
    0x0020, // Space
    0x0061, // 'a'
    0x0064, // 'd'
    0x006c, // 'l'
    0x0031, // '1'
    0x591c, // '夜'
    0x5e8f, // '序'
];

/// Modifier masks sampled during Phase 2C: None, Shift, Ctrl, Ctrl+Shift, Alt, Super.
pub(super) const MODIFIERS_POOL: [u32; 6] = [0, 1, 4, 5, 8, 64];

/// Vertical scroll deltas sampled during Phase 2C (including `None` and zero).
pub(super) const SCROLL_POOL: [Option<f64>; 6] = [
    None,
    Some(120.0),
    Some(-120.0),
    Some(18.5),
    Some(-24.25),
    Some(0.0),
];

/// Returns the ordered list of interactive surfaces probed in Phase 2A.
pub(super) fn geometry_probe_surfaces() -> [ShellSurface; 5] {
    [
        ShellSurface::QuickDeck,
        ShellSurface::Launcher,
        ShellSurface::AiDrawer,
        ShellSurface::Studio(Some(StudioTab::Appearance)),
        ShellSurface::Notifications,
    ]
}

/// Phase 2A: Open -> `InspectTree` non-zero geometry check -> Close -> clean unmap check.
pub(super) async fn run_geometry_open_unmap_checks(
    config: &MonkeyConfig,
    client: &mut IpcClient,
    latency: &mut LatencyTracker,
    failures: &mut Vec<String>,
    invariants: &mut Vec<String>,
) -> Result<(), MonkeyHarnessError> {
    for probe_surface in geometry_probe_surfaces() {
        let ns = probe_surface.namespace();
        let _ = timed_call(
            client,
            &config.socket_path,
            DaemonRequest::Surface {
                surface: probe_surface.clone(),
                action: SurfaceAction::Open,
            },
            latency,
        )
        .await?;

        let tree_open = fetch_tree(client, &config.socket_path, latency).await?;
        if !tree_open.mapped_surfaces.iter().any(|s| s == ns) {
            failures.push(format!(
                "Stage 2 geometry check: opened surface '{ns}' missing from InspectTree.mapped_surfaces {:?}",
                tree_open.mapped_surfaces
            ));
        }
        if tree_open.widget_count == 0 {
            failures.push(format!(
                "Stage 2 geometry check: opened surface '{ns}' reported widget_count == 0"
            ));
        }

        let _ = timed_call(
            client,
            &config.socket_path,
            DaemonRequest::Surface {
                surface: probe_surface,
                action: SurfaceAction::Close,
            },
            latency,
        )
        .await?;

        let tree_closed = fetch_tree(client, &config.socket_path, latency).await?;
        if tree_closed.mapped_surfaces.iter().any(|s| s == ns) {
            failures.push(format!(
                "Stage 2 unmap check: closed surface '{ns}' remained mapped in InspectTree {:?}",
                tree_closed.mapped_surfaces
            ));
        }
    }
    invariants.push(
        "Open non-zero widget geometry & clean close unmap verified via InspectTree (including niridesk-ai)"
            .to_string(),
    );
    Ok(())
}

/// Builds a single Phase 2C fuzz action using the exact RNG consumption order.
pub(super) fn build_fuzz_action(step: usize, rng: &mut MonkeyRng) -> MonkeyAction {
    let target = random_interactive_surface(rng);
    match step % 3 {
        0 => MonkeyAction::SyntheticKey {
            surface: target,
            keyval: *rng.choose(&KEYVALS),
            modifiers: *rng.choose(&MODIFIERS_POOL),
        },
        1 => {
            let x = rng.range_f64(-16.0, 1280.0);
            let y = rng.range_f64(-16.0, 900.0);
            let button = match rng.range_u64(4) {
                0 => None,
                1 => Some(1),
                2 => Some(2),
                _ => Some(3),
            };
            let scroll_dy = *rng.choose(&SCROLL_POOL);
            MonkeyAction::SyntheticPointer {
                surface: target,
                x,
                y,
                button,
                scroll_dy,
            }
        }
        _ => MonkeyAction::RapidSurfaceToggle {
            surface: target,
            iterations: rng.range_inclusive(4, 20) as u32,
        },
    }
}

/// Phase 2C: Dispatches `fuzz_ops` synthetic key/pointer/toggle probes and restores DND state.
pub(super) async fn run_input_fuzz_loop(
    config: &MonkeyConfig,
    client: &mut IpcClient,
    rng: &mut MonkeyRng,
    mut wayland_input: Option<&mut WaylandVirtualInput>,
    fuzz_ops: usize,
    latency: &mut LatencyTracker,
    failures: &mut Vec<String>,
) -> Result<(), MonkeyHarnessError> {
    let pre_fuzz_dnd = fetch_snapshot(client, &config.socket_path)
        .await?
        .dnd_enabled;

    for step in 0..fuzz_ops {
        let action = build_fuzz_action(step, rng);

        // Mirror key and pointer events into the authorized nested compositor when connected.
        if let Some(wl) = wayland_input.as_deref_mut() {
            match &action {
                MonkeyAction::SyntheticKey {
                    keyval, modifiers, ..
                } => {
                    let _ = wl.inject_key(gdk_keyval_to_evdev(*keyval), *modifiers);
                }
                MonkeyAction::SyntheticPointer {
                    x,
                    y,
                    button,
                    scroll_dy,
                    ..
                } => {
                    let wx = x.max(0.0) as u32;
                    let wy = y.max(0.0) as u32;
                    let _ = wl.inject_pointer(wx, wy, 1600, 1000, *button, *scroll_dy);
                }
                _ => {}
            }
        }

        let resp = timed_call(
            client,
            &config.socket_path,
            DaemonRequest::MonkeyProbe(action),
            latency,
        )
        .await?;

        match resp {
            DaemonResponse::MonkeyReport(rep) => {
                if !rep.ok {
                    failures.push(format!("Stage 2 probe #{step} returned ok=false"));
                }
                if !rep.warnings.is_empty() {
                    failures.push(format!(
                        "Stage 2 probe #{step} emitted warnings: {:?}",
                        rep.warnings
                    ));
                }
            }
            DaemonResponse::Error { code, message } => {
                failures.push(format!("Stage 2 probe #{step} error {code:?}: {message}"));
            }
            _ => {}
        }
    }

    // Restore DND if SyntheticKey('d') on Notifications toggled it during the fuzz loop.
    let post_fuzz_snap = fetch_snapshot(client, &config.socket_path).await?;
    if post_fuzz_snap.dnd_enabled != pre_fuzz_dnd {
        let _ = timed_call(
            client,
            &config.socket_path,
            DaemonRequest::DoNotDisturbToggle,
            latency,
        )
        .await?;
    }

    Ok(())
}
