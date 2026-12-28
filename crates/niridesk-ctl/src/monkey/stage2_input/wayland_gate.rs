//! Stage 2B: Real Wayland `zwp_virtual_keyboard_v1` keyboard control gate.
//!
//! Covers:
//! - Connecting `WaylandVirtualInput` only when explicitly requested (`--wayland-input`) or
//!   running against a live external daemon inside an authorized nested Wayland compositor.
//! - End-to-end keyboard focus & progressive `Esc` verification across Launcher, Clipboard,
//!   Notifications (including DND toggle & restore via `KEY_D`), and AiDrawer.
//! - Shared snapshot polling helpers (`wait_for_surface_closed`, `wait_for_dnd_state`).
//!
//! Does NOT touch the host compositor when running outside an authorized nested session.

use std::path::Path;
use std::time::Duration;

use niridesk_ipc::{
    DaemonRequest, DaemonResponse, IpcClient, MonkeyAction, ShellSurface, SurfaceAction,
};

use crate::wayland_input::{
    EVDEV_KEY_A, EVDEV_KEY_D, EVDEV_KEY_DOWN, EVDEV_KEY_ESC, EVDEV_KEY_L, EVDEV_KEY_RIGHT,
    EVDEV_KEY_TAB, EVDEV_KEY_UP, WaylandVirtualInput, is_isolated_wayland_probe_authorized,
};

use super::super::helpers::{close_all_interactive_surfaces, fetch_snapshot_timed, timed_call};
use super::super::types::{LatencyTracker, MonkeyConfig, MonkeyHarnessError};

/// Connects Wayland virtual input whenever explicitly requested (`--wayland-input`) OR
/// running against a live external daemon inside an authorized nested Wayland compositor.
pub(super) fn connect_wayland_input_if_needed(
    config: &MonkeyConfig,
    is_external_daemon: bool,
    failures: &mut Vec<String>,
) -> Option<WaylandVirtualInput> {
    let should_try_wayland =
        config.wayland_input || (is_external_daemon && is_isolated_wayland_probe_authorized());
    if !should_try_wayland {
        return None;
    }

    match WaylandVirtualInput::try_connect_authorized() {
        Ok(opt) => {
            if opt.is_none() && config.wayland_input && is_external_daemon {
                failures.push(
                    "Stage 2 Wayland input requested (--wayland-input), but environment is not an authorized nested Wayland session or WAYLAND_DISPLAY is unset".to_string(),
                );
            }
            opt
        }
        Err(err) => {
            failures.push(err);
            None
        }
    }
}

/// Executes the real Wayland `zwp_virtual_keyboard_v1` control gate across four surfaces.
pub(super) async fn run_real_wayland_keyboard_control_gate(
    config: &MonkeyConfig,
    client: &mut IpcClient,
    wl: &mut WaylandVirtualInput,
    latency: &mut LatencyTracker,
    failures: &mut Vec<String>,
) -> Result<(), MonkeyHarnessError> {
    close_all_interactive_surfaces(client, &config.socket_path).await?;
    tokio::time::sleep(Duration::from_millis(30)).await;

    gate_launcher(config, client, wl, latency, failures).await?;
    gate_clipboard(config, client, wl, latency, failures).await?;
    gate_notifications(config, client, wl, latency, failures).await?;
    let failures_before_ai = failures.len();
    gate_ai_drawer(config, client, wl, latency, failures).await?;
    if failures.len() == failures_before_ai {
        // Let the first layer unmap while GTK still retains its renderer.
        // Close the next opening before its first paint. The following open
        // must attach a *new* buffer even though the content is unchanged.
        tokio::time::sleep(Duration::from_millis(330)).await;
        for action in [SurfaceAction::Open, SurfaceAction::Close] {
            let _ = timed_call(
                client,
                &config.socket_path,
                DaemonRequest::Surface { surface: ShellSurface::AiDrawer, action },
                latency,
            )
            .await?;
        }
        tokio::time::sleep(Duration::from_millis(65)).await;
        gate_ai_drawer(config, client, wl, latency, failures).await?;
    }
    Ok(())
}

/// 1. Launcher (`Mod+Space`): KEY_A, KEY_L, KEY_DOWN, KEY_TAB, 1st KEY_ESC (clears "al",
///    keeps Omni-Ray open), 2nd KEY_ESC -> closes `niridesk-omniray`.
async fn gate_launcher(
    config: &MonkeyConfig,
    client: &mut IpcClient,
    wl: &mut WaylandVirtualInput,
    latency: &mut LatencyTracker,
    failures: &mut Vec<String>,
) -> Result<(), MonkeyHarnessError> {
    let _ = timed_call(
        client,
        &config.socket_path,
        DaemonRequest::Surface {
            surface: ShellSurface::Launcher,
            action: SurfaceAction::Open,
        },
        latency,
    )
    .await?;
    if !wait_for_focus(client, &config.socket_path, "niridesk-omniray", latency, failures).await? {
        return Ok(());
    }
    let open_snap = fetch_snapshot_timed(client, &config.socket_path, latency).await?;
    if !open_snap.open_surfaces.iter().any(|s| s == "niridesk-omniray") {
        failures.push(format!(
            "Wayland Keyboard Gate (Launcher): expected niridesk-omniray open, got {:?}",
            open_snap.open_surfaces
        ));
        return Ok(());
    }

    for key in [EVDEV_KEY_A, EVDEV_KEY_L, EVDEV_KEY_DOWN, EVDEV_KEY_TAB] {
        if let Err(err) = wl.inject_key_roundtrip(key, 0) {
            failures.push(format!("Wayland Keyboard Gate (Launcher key {key}): {err}"));
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    // Progressive Esc #1: non-empty query "al" must be cleared while keeping Omni-Ray open.
    if let Err(err) = wl.inject_key_roundtrip(EVDEV_KEY_ESC, 0) {
        failures.push(format!("Wayland Keyboard Gate (Launcher 1st KEY_ESC): {err}"));
    }
    tokio::time::sleep(Duration::from_millis(30)).await;
    let after_first_esc = fetch_snapshot_timed(client, &config.socket_path, latency).await?;
    if !after_first_esc
        .open_surfaces
        .iter()
        .any(|s| s == "niridesk-omniray")
    {
        failures.push(
            "Wayland Keyboard Gate (Launcher 1st KEY_ESC): expected progressive Esc to clear non-empty query and keep niridesk-omniray open"
                .to_string(),
        );
        return Ok(());
    }

    // Progressive Esc #2: now-empty query must close `niridesk-omniray` cleanly.
    if let Err(err) = wl.inject_key_roundtrip(EVDEV_KEY_ESC, 0) {
        failures.push(format!("Wayland Keyboard Gate (Launcher 2nd KEY_ESC): {err}"));
    }
    let closed =
        wait_for_surface_closed(client, &config.socket_path, "niridesk-omniray", latency).await?;
    if !closed {
        failures.push(
            "Wayland Keyboard Gate (Launcher): real Wayland 2nd KEY_ESC failed to close niridesk-omniray (surface did not hold KeyboardMode::Exclusive focus)"
                .to_string(),
        );
        close_all_interactive_surfaces(client, &config.socket_path).await?;
    }
    Ok(())
}

/// 2. Clipboard (`Mod+V`): seed 2 items, KEY_DOWN, KEY_UP, KEY_ESC -> closes `niridesk-omniray`.
async fn gate_clipboard(
    config: &MonkeyConfig,
    client: &mut IpcClient,
    wl: &mut WaylandVirtualInput,
    latency: &mut LatencyTracker,
    failures: &mut Vec<String>,
) -> Result<(), MonkeyHarnessError> {
    for sample in ["NiriDesk Clipboard Row 1", "NiriDesk Clipboard Row 2"] {
        let _ = timed_call(
            client,
            &config.socket_path,
            DaemonRequest::MonkeyProbe(MonkeyAction::ClipboardInject {
                mime_type: "text/plain;charset=utf-8".to_string(),
                payload: sample.as_bytes().to_vec(),
            }),
            latency,
        )
        .await?;
    }
    let _ = timed_call(
        client,
        &config.socket_path,
        DaemonRequest::Surface {
            surface: ShellSurface::Clipboard,
            action: SurfaceAction::Open,
        },
        latency,
    )
    .await?;
    if !wait_for_focus(client, &config.socket_path, "niridesk-omniray", latency, failures).await? {
        return Ok(());
    }
    for key in [EVDEV_KEY_DOWN, EVDEV_KEY_UP] {
        if let Err(err) = wl.inject_key_roundtrip(key, 0) {
            failures.push(format!("Wayland Keyboard Gate (Clipboard key {key}): {err}"));
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    if let Err(err) = wl.inject_key_roundtrip(EVDEV_KEY_ESC, 0) {
        failures.push(format!("Wayland Keyboard Gate (Clipboard KEY_ESC): {err}"));
    }
    let clip_closed =
        wait_for_surface_closed(client, &config.socket_path, "niridesk-omniray", latency).await?;
    if !clip_closed {
        failures.push(
            "Wayland Keyboard Gate (Clipboard): real Wayland KEY_ESC failed to close niridesk-omniray"
                .to_string(),
        );
        close_all_interactive_surfaces(client, &config.socket_path).await?;
    }
    Ok(())
}

/// 3. Notifications (`Mod+N`): seed cards, KEY_DOWN, KEY_D (assert DND toggled), KEY_D (restore),
///    KEY_RIGHT, KEY_ESC -> closes `niridesk-notifications`.
async fn gate_notifications(
    config: &MonkeyConfig,
    client: &mut IpcClient,
    wl: &mut WaylandVirtualInput,
    latency: &mut LatencyTracker,
    failures: &mut Vec<String>,
) -> Result<(), MonkeyHarnessError> {
    let _ = timed_call(
        client,
        &config.socket_path,
        DaemonRequest::MonkeyProbe(MonkeyAction::NotificationFlood {
            count: 2,
            urgency: 1,
        }),
        latency,
    )
    .await?;
    let dnd_before = fetch_snapshot_timed(client, &config.socket_path, latency)
        .await?
        .dnd_enabled;

    let _ = timed_call(
        client,
        &config.socket_path,
        DaemonRequest::Surface {
            surface: ShellSurface::Notifications,
            action: SurfaceAction::Open,
        },
        latency,
    )
    .await?;
    if !wait_for_focus(client, &config.socket_path, "niridesk-notifications", latency, failures).await? {
        return Ok(());
    }

    if let Err(err) = wl.inject_key_roundtrip(EVDEV_KEY_DOWN, 0) {
        failures.push(format!("Wayland Keyboard Gate (Notifications KEY_DOWN): {err}"));
    }
    tokio::time::sleep(Duration::from_millis(15)).await;

    if let Err(err) = wl.inject_key_roundtrip(EVDEV_KEY_D, 0) {
        failures.push(format!("Wayland Keyboard Gate (Notifications KEY_D #1): {err}"));
    }
    let dnd_toggled =
        wait_for_dnd_state(client, &config.socket_path, !dnd_before, latency).await?;
    if !dnd_toggled {
        failures.push(format!(
            "Wayland Keyboard Gate (Notifications): real Wayland KEY_D failed to toggle snapshot.dnd_enabled from {dnd_before} to {}",
            !dnd_before
        ));
    }

    if let Err(err) = wl.inject_key_roundtrip(EVDEV_KEY_D, 0) {
        failures.push(format!("Wayland Keyboard Gate (Notifications KEY_D #2): {err}"));
    }
    let dnd_restored =
        wait_for_dnd_state(client, &config.socket_path, dnd_before, latency).await?;
    if !dnd_restored {
        failures.push(format!(
            "Wayland Keyboard Gate (Notifications): second real Wayland KEY_D failed to restore snapshot.dnd_enabled to {dnd_before}"
        ));
    }

    if let Err(err) = wl.inject_key_roundtrip(EVDEV_KEY_RIGHT, 0) {
        failures.push(format!("Wayland Keyboard Gate (Notifications KEY_RIGHT): {err}"));
    }
    tokio::time::sleep(Duration::from_millis(15)).await;

    if let Err(err) = wl.inject_key_roundtrip(EVDEV_KEY_ESC, 0) {
        failures.push(format!("Wayland Keyboard Gate (Notifications KEY_ESC): {err}"));
    }
    let notif_closed =
        wait_for_surface_closed(client, &config.socket_path, "niridesk-notifications", latency)
            .await?;
    if !notif_closed {
        failures.push(
            "Wayland Keyboard Gate (Notifications): real Wayland KEY_ESC failed to close niridesk-notifications"
                .to_string(),
        );
        close_all_interactive_surfaces(client, &config.socket_path).await?;
    }
    Ok(())
}

/// 4. AiDrawer (`Mod+A`): KEY_ESC -> closes `niridesk-ai`.
async fn gate_ai_drawer(
    config: &MonkeyConfig,
    client: &mut IpcClient,
    wl: &mut WaylandVirtualInput,
    latency: &mut LatencyTracker,
    failures: &mut Vec<String>,
) -> Result<(), MonkeyHarnessError> {
    let _ = timed_call(
        client,
        &config.socket_path,
        DaemonRequest::Surface {
            surface: ShellSurface::AiDrawer,
            action: SurfaceAction::Open,
        },
        latency,
    )
    .await?;
    if !wait_for_focus(client, &config.socket_path, "niridesk-ai", latency, failures).await? {
        return Ok(());
    }
    if let Err(err) = wl.inject_key_roundtrip(EVDEV_KEY_ESC, 0) {
        failures.push(format!("Wayland Keyboard Gate (AiDrawer KEY_ESC): {err}"));
    }
    let ai_closed =
        wait_for_surface_closed(client, &config.socket_path, "niridesk-ai", latency).await?;
    if !ai_closed {
        failures.push(
            "Wayland Keyboard Gate (AiDrawer): real Wayland KEY_ESC failed to close niridesk-ai"
                .to_string(),
        );
        close_all_interactive_surfaces(client, &config.socket_path).await?;
    }
    Ok(())
}

/// Keep the existing 50 ms focus budget. After a failed handoff, injecting a
/// key could send it to another window. Fail the gate without retrying a key.
async fn wait_for_focus(
    client: &mut IpcClient,
    sock: &Path,
    namespace: &str,
    latency: &mut LatencyTracker,
    failures: &mut Vec<String>,
) -> Result<bool, MonkeyHarnessError> {
    let deadline = tokio::time::Instant::now() + Duration::from_millis(50);
    loop {
        let response = timed_call(
            client,
            sock,
            DaemonRequest::MonkeyProbe(MonkeyAction::KeyboardFocus),
            latency,
        )
        .await?;
        if matches!(response, DaemonResponse::KeyboardFocus { namespace: Some(ref key) } if key == namespace) {
            return Ok(true);
        }
        let now = tokio::time::Instant::now();
        if now >= deadline {
            failures.push(format!(
                "Wayland Keyboard Gate: {namespace} did not acquire keyboard focus in 50 ms"
            ));
            close_all_interactive_surfaces(client, sock).await?;
            return Ok(false);
        }
        tokio::time::sleep_until(deadline.min(now + Duration::from_millis(5))).await;
    }
}

async fn wait_for_surface_closed(
    client: &mut IpcClient,
    sock: &Path,
    namespace: &str,
    latency: &mut LatencyTracker,
) -> Result<bool, MonkeyHarnessError> {
    tokio::time::sleep(Duration::from_millis(45)).await;
    for _ in 0..10 {
        let snap = fetch_snapshot_timed(client, sock, latency).await?;
        if !snap.open_surfaces.iter().any(|s| s == namespace) {
            return Ok(true);
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    Ok(false)
}

async fn wait_for_dnd_state(
    client: &mut IpcClient,
    sock: &Path,
    expected: bool,
    latency: &mut LatencyTracker,
) -> Result<bool, MonkeyHarnessError> {
    tokio::time::sleep(Duration::from_millis(45)).await;
    for _ in 0..10 {
        let snap = fetch_snapshot_timed(client, sock, latency).await?;
        if snap.dnd_enabled == expected {
            return Ok(true);
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock_daemon::{FaultInjection, MockShellHarness};

    #[tokio::test]
    async fn acknowledged_open_without_keyboard_focus_fails_and_closes() {
        let harness = MockShellHarness::spawn(false, FaultInjection::default()).await;
        let sock = &harness.socket_path;
        let mut client = IpcClient::connect(sock).await.unwrap();
        let mut latency = LatencyTracker::default();
        let mut failures = Vec::new();
        client
            .call(DaemonRequest::Surface {
                surface: ShellSurface::AiDrawer,
                action: SurfaceAction::Open,
            })
            .await
            .unwrap();
        let opened = fetch_snapshot_timed(&mut client, sock, &mut latency).await.unwrap();
        assert!(opened.open_surfaces.iter().any(|s| s == "niridesk-ai"));
        let ready = wait_for_focus(&mut client, sock, "niridesk-ai", &mut latency, &mut failures)
            .await
            .unwrap();
        assert!(!ready);
        assert_eq!(failures.len(), 1);
        assert!(failures[0].contains("niridesk-ai"));
        let closed = fetch_snapshot_timed(&mut client, sock, &mut latency).await.unwrap();
        assert!(!closed.open_surfaces.iter().any(|s| s == "niridesk-ai"));
    }
}
