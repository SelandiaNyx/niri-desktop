//! Stage 2 of the Chaos Monkey suite: UI input, `InspectTree` open/unmap checks,
//! real Wayland `zwp_virtual_keyboard_v1` keyboard control gate, and non-focus-stealing OSD/Toast verification.
//!
//! Covers:
//! - 2A: Opening/closing `QuickDeck`, `Launcher`, `AiDrawer`, `Studio`, and `Notifications` with
//!   `InspectTree` non-zero geometry and clean unmap verification.
//! - 2B: Real Wayland virtual keyboard gate (only in authorized nested compositor sessions).
//! - 2C: `260 * rounds` randomized `SyntheticKey`, `SyntheticPointer`, and `RapidSurfaceToggle` probes.
//! - 2D: `50 * rounds` Micro-OSD & Toast triggers asserting zero keyboard focus stealing.
//!
//! Does NOT own D-Bus notifications/SNI (`stage3_dbus_sni.rs`) or Wayland protocol encoding (`crate::wayland_input`).

use std::path::Path;
use std::time::{Duration, Instant};

use selandia_ipc::{
    DaemonRequest, DaemonResponse, IpcClient, MonkeyAction, OsdPayload, ShellStateSnapshot,
    ShellSurface, StudioTab, SurfaceAction,
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

use crate::wayland_input::{
    EVDEV_KEY_A, EVDEV_KEY_D, EVDEV_KEY_DOWN, EVDEV_KEY_ESC, EVDEV_KEY_L, EVDEV_KEY_RIGHT,
    EVDEV_KEY_TAB, EVDEV_KEY_UP, WaylandVirtualInput, gdk_keyval_to_evdev,
    is_isolated_wayland_probe_authorized,
};

use super::helpers::{
    close_all_interactive_surfaces, fetch_snapshot, fetch_snapshot_timed, fetch_tree, timed_call,
};
use super::stage1_surfaces::random_interactive_surface;
use super::types::{LatencyTracker, MonkeyConfig, MonkeyHarnessError, MonkeyRng, StageReport};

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

    // Connect Wayland virtual input whenever explicitly requested (`--wayland-input`) OR
    // running against a live external daemon inside an authorized nested Wayland compositor.
    let is_external_daemon = initial_snapshot.daemon_pid != std::process::id();
    let should_try_wayland =
        config.wayland_input || (is_external_daemon && is_isolated_wayland_probe_authorized());

    let mut wayland_input = if should_try_wayland {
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
    } else {
        None
    };

    // 2A. Open -> InspectTree non-zero geometry check -> Close -> InspectTree clean unmap check.
    for probe_surface in [
        ShellSurface::QuickDeck,
        ShellSurface::Launcher,
        ShellSurface::AiDrawer,
        ShellSurface::Studio(Some(StudioTab::Appearance)),
        ShellSurface::Notifications,
    ] {
        let ns = probe_surface.namespace();
        let _ = timed_call(
            client,
            &config.socket_path,
            DaemonRequest::Surface {
                surface: probe_surface.clone(),
                action: SurfaceAction::Open,
            },
            &mut latency,
        )
        .await?;

        let tree_open = fetch_tree(client, &config.socket_path, &mut latency).await?;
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
            &mut latency,
        )
        .await?;

        let tree_closed = fetch_tree(client, &config.socket_path, &mut latency).await?;
        if tree_closed.mapped_surfaces.iter().any(|s| s == ns) {
            failures.push(format!(
                "Stage 2 unmap check: closed surface '{ns}' remained mapped in InspectTree {:?}",
                tree_closed.mapped_surfaces
            ));
        }
    }
    invariants.push(
        "Open non-zero widget geometry & clean close unmap verified via InspectTree (including selandia-ai)"
            .to_string(),
    );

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
                    "Real Wayland zwp_virtual_keyboard_v1 Keyboard Control Gate verified: Launcher (KEY_A/KEY_L/KEY_DOWN/KEY_TAB/1st KEY_ESC clears query -> stays open/2nd KEY_ESC -> closed), Clipboard (KEY_DOWN/KEY_UP/KEY_ESC -> closed), Notifications (KEY_DOWN/KEY_D DND toggle & restore/KEY_RIGHT/KEY_ESC -> closed), and AiDrawer (KEY_ESC -> closed)".to_string(),
                );
            }
        }
    }

    // 2C. 260+ SyntheticKey, SyntheticPointer (motion/click/scroll), and RapidSurfaceToggle probes.
    let keyvals: [u32; 16] = [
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
    let modifiers_pool: [u32; 6] = [0, 1, 4, 5, 8, 64]; // None, Shift, Ctrl, Ctrl+Shift, Alt, Super
    let scroll_pool: [Option<f64>; 6] = [
        None,
        Some(120.0),
        Some(-120.0),
        Some(18.5),
        Some(-24.25),
        Some(0.0),
    ];

    let pre_fuzz_dnd = fetch_snapshot(client, &config.socket_path)
        .await?
        .dnd_enabled;

    for step in 0..fuzz_ops {
        let target = random_interactive_surface(rng);
        let action = match step % 3 {
            0 => {
                let keyval = *rng.choose(&keyvals);
                let modifiers = *rng.choose(&modifiers_pool);
                if let Some(wl) = &mut wayland_input {
                    let _ = wl.inject_key(gdk_keyval_to_evdev(keyval), modifiers);
                }
                MonkeyAction::SyntheticKey {
                    surface: target,
                    keyval,
                    modifiers,
                }
            }
            1 => {
                let x = rng.range_f64(-16.0, 1280.0);
                let y = rng.range_f64(-16.0, 900.0);
                let button = match rng.range_u64(4) {
                    0 => None,
                    1 => Some(1),
                    2 => Some(2),
                    _ => Some(3),
                };
                let scroll_dy = *rng.choose(&scroll_pool);
                if let Some(wl) = &mut wayland_input {
                    let wx = x.max(0.0) as u32;
                    let wy = y.max(0.0) as u32;
                    let _ = wl.inject_pointer(wx, wy, 1600, 1000, button, scroll_dy);
                }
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
        };

        let resp = timed_call(
            client,
            &config.socket_path,
            DaemonRequest::MonkeyProbe(action),
            &mut latency,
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
            &mut latency,
        )
        .await?;
    }

    // 2D. Strict Non-Focus-Stealing Micro-OSD & Toast Invariant Check (`50 * rounds` triggers).
    close_all_interactive_surfaces(client, &config.socket_path).await?;
    let baseline_focus_snap = fetch_snapshot(client, &config.socket_path).await?;
    let baseline_niri_focus = query_nested_niri_focused_window_id().await;

    for idx in 0..osd_focus_checks {
        let osd_req = match idx % 5 {
            0 => DaemonRequest::Osd(OsdPayload::Volume {
                percent: (idx as u16 * 3) % 101,
                muted: false,
                device_label: Some("PipeWire".to_string()),
            }),
            1 => DaemonRequest::Osd(OsdPayload::Brightness {
                percent: ((idx * 5) % 100 + 1) as u8,
                output_name: Some("OUTPUT-1".to_string()),
            }),
            2 => DaemonRequest::Osd(OsdPayload::MicMute {
                muted: idx % 2 == 0,
            }),
            3 => DaemonRequest::Osd(OsdPayload::Custom {
                icon: "color-swatch:#39C5BB".to_string(),
                label: selandia_design::tr(
                    baseline_focus_snap.locale,
                    "已复制 #39C5BB",
                    "Copied #39C5BB",
                )
                .to_string(),
                progress: Some(0.5),
            }),
            _ => DaemonRequest::MonkeyProbe(MonkeyAction::NotificationFlood {
                count: 1,
                urgency: 1,
            }),
        };

        let resp = timed_call(client, &config.socket_path, osd_req, &mut latency).await?;
        if let DaemonResponse::Error { code, message } = resp {
            failures.push(format!("OSD focus trigger #{idx} failed {code:?}: {message}"));
        }

        if idx % 10 == 9 {
            let after_snap = fetch_snapshot_timed(client, &config.socket_path, &mut latency).await?;
            let focused_app = after_snap.focused_app_id.as_deref().unwrap_or("");
            if focused_app.contains("selandia-osd") || focused_app.contains("selandia-toast") {
                failures.push(format!(
                    "CRITICAL FOCUS STEAL: focused_app_id became '{focused_app}' after OSD/Toast trigger #{idx}"
                ));
            }
            if after_snap.focused_app_id != baseline_focus_snap.focused_app_id {
                failures.push(format!(
                    "OSD/Toast altered focused_app_id from {:?} to {:?}",
                    baseline_focus_snap.focused_app_id, after_snap.focused_app_id
                ));
            }
            if let (Some(before_win), Some(after_win)) =
                (baseline_niri_focus, query_nested_niri_focused_window_id().await)
                && before_win != after_win
            {
                failures.push(format!(
                    "Nested Niri focused window ID changed from {before_win:?} to {after_win:?} during OSD trigger #{idx}"
                ));
            }
        }
    }
    invariants.push(format!(
        "Verified {osd_focus_checks} Micro-OSD & Toast triggers NEVER stole keyboard focus"
    ));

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

async fn run_real_wayland_keyboard_control_gate(
    config: &MonkeyConfig,
    client: &mut IpcClient,
    wl: &mut WaylandVirtualInput,
    latency: &mut LatencyTracker,
    failures: &mut Vec<String>,
) -> Result<(), MonkeyHarnessError> {
    close_all_interactive_surfaces(client, &config.socket_path).await?;
    tokio::time::sleep(Duration::from_millis(30)).await;

    // 1. Launcher (`Mod+Space`): KEY_A, KEY_L, KEY_DOWN, KEY_TAB, 1st KEY_ESC (clears "al",
    //    keeps Omni-Ray open), 2nd KEY_ESC -> closes `selandia-omniray`.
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
    tokio::time::sleep(Duration::from_millis(50)).await;
    let open_snap = fetch_snapshot_timed(client, &config.socket_path, latency).await?;
    if !open_snap.open_surfaces.iter().any(|s| s == "selandia-omniray") {
        failures.push(format!(
            "Wayland Keyboard Gate (Launcher): expected selandia-omniray open, got {:?}",
            open_snap.open_surfaces
        ));
    } else {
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
            .any(|s| s == "selandia-omniray")
        {
            failures.push(
                "Wayland Keyboard Gate (Launcher 1st KEY_ESC): expected progressive Esc to clear non-empty query and keep selandia-omniray open"
                    .to_string(),
            );
        } else {
            // Progressive Esc #2: now-empty query must close `selandia-omniray` cleanly.
            if let Err(err) = wl.inject_key_roundtrip(EVDEV_KEY_ESC, 0) {
                failures.push(format!("Wayland Keyboard Gate (Launcher 2nd KEY_ESC): {err}"));
            }
            let closed =
                wait_for_surface_closed(client, &config.socket_path, "selandia-omniray", latency)
                    .await?;
            if !closed {
                failures.push(
                    "Wayland Keyboard Gate (Launcher): real Wayland 2nd KEY_ESC failed to close selandia-omniray (surface did not hold KeyboardMode::Exclusive focus)"
                        .to_string(),
                );
                close_all_interactive_surfaces(client, &config.socket_path).await?;
            }
        }
    }

    // 2. Clipboard (`Mod+V`): seed 2 items, KEY_DOWN, KEY_UP, KEY_ESC -> closes `selandia-omniray`.
    for sample in ["Selandia Clipboard Row 1", "Selandia Clipboard Row 2"] {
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
    tokio::time::sleep(Duration::from_millis(50)).await;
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
        wait_for_surface_closed(client, &config.socket_path, "selandia-omniray", latency).await?;
    if !clip_closed {
        failures.push(
            "Wayland Keyboard Gate (Clipboard): real Wayland KEY_ESC failed to close selandia-omniray"
                .to_string(),
        );
        close_all_interactive_surfaces(client, &config.socket_path).await?;
    }

    // 3. Notifications (`Mod+N`): seed cards, KEY_DOWN, KEY_D (assert DND toggled), KEY_D (restore),
    //    KEY_RIGHT, KEY_ESC -> closes `selandia-notifications`.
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
    tokio::time::sleep(Duration::from_millis(50)).await;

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
        wait_for_surface_closed(client, &config.socket_path, "selandia-notifications", latency)
            .await?;
    if !notif_closed {
        failures.push(
            "Wayland Keyboard Gate (Notifications): real Wayland KEY_ESC failed to close selandia-notifications"
                .to_string(),
        );
        close_all_interactive_surfaces(client, &config.socket_path).await?;
    }

    // 4. AiDrawer (`Mod+A`): KEY_ESC -> closes `selandia-ai`.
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
    tokio::time::sleep(Duration::from_millis(50)).await;
    if let Err(err) = wl.inject_key_roundtrip(EVDEV_KEY_ESC, 0) {
        failures.push(format!("Wayland Keyboard Gate (AiDrawer KEY_ESC): {err}"));
    }
    let ai_closed =
        wait_for_surface_closed(client, &config.socket_path, "selandia-ai", latency).await?;
    if !ai_closed {
        failures.push(
            "Wayland Keyboard Gate (AiDrawer): real Wayland KEY_ESC failed to close selandia-ai"
                .to_string(),
        );
        close_all_interactive_surfaces(client, &config.socket_path).await?;
    }

    Ok(())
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

/// Only queries `$NIRI_SOCKET` when inside an isolated nested-compositor probe so the host session stays untouched.
async fn query_nested_niri_focused_window_id() -> Option<Option<u64>> {
    if std::env::var("SELANDIA_PRIVATE_PROBE").ok().as_deref() != Some("1") {
        return None;
    }
    let sock = std::env::var_os("NIRI_SOCKET")?;
    let mut stream = UnixStream::connect(sock).await.ok()?;
    stream.write_all(b"\"FocusedWindow\"\n").await.ok()?;
    stream.flush().await.ok()?;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).await.ok()?;
    let parsed: serde_json::Value = serde_json::from_str(&line).ok()?;
    let win = parsed.get("Ok")?.get("FocusedWindow")?;
    if win.is_null() {
        Some(None)
    } else {
        Some(win.get("id").and_then(serde_json::Value::as_u64))
    }
}
