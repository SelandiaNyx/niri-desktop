//! Stage 2 of the Chaos Monkey suite: UI input, `InspectTree` open/unmap checks,
//! real Wayland `zwp_virtual_keyboard_v1` keyboard control gate, and non-focus-stealing OSD/Toast verification.
//!
//! Submodule layout:
//! - [`geometry_fuzz`]: Phase 2A (`InspectTree` open/unmap checks) and Phase 2C (randomized input fuzz loop).
//! - [`wayland_gate`]: Optional isolated Wayland virtual-input connection and Phase 2B keyboard control gate.
//! - [`osd_focus`]: Phase 2D non-focus-stealing Micro-OSD & Toast checks and nested Niri focus query.
//! - `tests`: Focused pure unit tests for action generation, focus invariants, and parser edge cases.
//!
//! Does NOT own D-Bus notifications/SNI (`stage3_dbus_sni.rs`) or Wayland protocol encoding (`crate::wayland_input`).
//! Zero GTK / Zero `niridesk-sys`.

mod geometry_fuzz;
mod osd_focus;
#[cfg(test)]
mod tests;
mod wayland_gate;

use std::time::Instant;

use niridesk_ipc::{IpcClient, ShellStateSnapshot};

use self::geometry_fuzz::{run_geometry_open_unmap_checks, run_input_fuzz_loop};
use self::osd_focus::run_osd_focus_checks;
use self::wayland_gate::{
    connect_wayland_input_if_needed, run_real_wayland_keyboard_control_gate,
};
use super::helpers::close_all_interactive_surfaces;
use super::types::{LatencyTracker, MonkeyConfig, MonkeyHarnessError, MonkeyRng, StageReport};

/// Executes all four phases of Stage 2 (2A–2D) and returns the stage report,
/// collected latency tracker, and whether the real Wayland keyboard gate passed.
pub(super) async fn run_stage_2_input_and_focus(
    config: &MonkeyConfig,
    client: &mut IpcClient,
    rng: &mut MonkeyRng,
    initial_snapshot: &ShellStateSnapshot,
) -> Result<(StageReport, LatencyTracker, bool), MonkeyHarnessError> {
    let started = Instant::now();
    let fuzz_ops = 260usize * (config.rounds as usize);
    let osd_focus_checks = 50usize * (config.rounds as usize);
    let mut latency = LatencyTracker::with_capacity(fuzz_ops + osd_focus_checks + 64);
    let mut failures = Vec::new();
    let mut invariants = Vec::new();
    let mut wayland_keyboard_gate_verified = false;

    let is_external_daemon = initial_snapshot.daemon_pid != std::process::id();
    let mut wayland_input =
        connect_wayland_input_if_needed(config, is_external_daemon, &mut failures);

    // 2A. Open -> InspectTree non-zero geometry check -> Close -> InspectTree clean unmap check.
    run_geometry_open_unmap_checks(config, client, &mut latency, &mut failures, &mut invariants)
        .await?;

    // 2B. Real Wayland `zwp_virtual_keyboard_v1` Keyboard Control Gate (when active in nested Niri).
    if is_external_daemon && let Some(wl) = &mut wayland_input {
        if !wl.has_keyboard() {
            failures.push(
                "Stage 2 Real Wayland Keyboard Gate: compositor did not expose zwp_virtual_keyboard_manager_v1"
                    .to_string(),
            );
        } else {
            let gate_before_failures = failures.len();
            run_real_wayland_keyboard_control_gate(
                config,
                client,
                wl,
                &mut latency,
                &mut failures,
            )
            .await?;
            if failures.len() == gate_before_failures {
                wayland_keyboard_gate_verified = true;
                invariants.push(
                    "Real Wayland zwp_virtual_keyboard_v1 Keyboard Control Gate verified: Launcher (KEY_A/KEY_L/KEY_DOWN/KEY_TAB/1st KEY_ESC clears query -> stays open/2nd KEY_ESC -> closed), Clipboard (KEY_DOWN/KEY_UP/KEY_ESC -> closed), Notifications (KEY_DOWN/KEY_D DND toggle & restore/KEY_RIGHT/KEY_ESC -> closed), and AiDrawer (KEY_ESC -> closed, quick remap -> focus -> KEY_ESC -> closed)".to_string(),
                );
            }
        }
    }

    // 2C. 260+ SyntheticKey, SyntheticPointer (motion/click/scroll), and RapidSurfaceToggle probes.
    run_input_fuzz_loop(
        config,
        client,
        rng,
        wayland_input.as_mut(),
        fuzz_ops,
        &mut latency,
        &mut failures,
    )
    .await?;

    // 2D. Strict Non-Focus-Stealing Micro-OSD & Toast Invariant Check (`50 * rounds` triggers).
    run_osd_focus_checks(
        config,
        client,
        osd_focus_checks,
        &mut latency,
        &mut failures,
        &mut invariants,
    )
    .await?;

    close_all_interactive_surfaces(client, &config.socket_path).await?;
    let summary = latency.summarize();
    let report = StageReport {
        stage_number: 2,
        name: "UI Input, Real Wayland VirtualKeyboard Gate & Non-Focus-Stealing OSD".to_string(),
        passed: failures.is_empty(),
        operations: summary.count,
        duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        latency: summary,
        invariants_verified: invariants,
        failures,
    };
    Ok((report, latency, wayland_keyboard_gate_verified))
}
