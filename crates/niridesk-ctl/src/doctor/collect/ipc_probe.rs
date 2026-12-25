//! Read-only `niridesk-shell` Unix socket IPC probe for `niridesk-ctl doctor`.
//!
//! - **Owns**: Bounded `DaemonRequest::GetStateSnapshot` oneshot RPC and non-PII projection into
//!   [`DoctorShellProbe`] with microsecond round-trip latency measurement.
//! - **Does NOT own**: `niridesk-stage` probing (`crate::doctor::stage_probe`), subprocess probes
//!   (`exec.rs`, `system_probes.rs`), error-string redaction (`mod.rs`), or health checks
//!   (`crate::doctor::checks`).
//! - **Safety & hardware boundaries**: Strictly read-only, capped at `1 s`, never opens DRM
//!   devices, and omits PII fields (callers redact `error` before emitting); zero GTK, zero
//!   `niridesk-sys`.

use std::path::Path;
use std::time::{Duration, Instant};

use niridesk_ipc::{DaemonRequest, DaemonResponse, IpcClient};

use crate::doctor::types::DoctorShellProbe;

const IPC_PROBE_TIMEOUT: Duration = Duration::from_secs(1);

pub(super) async fn probe_shell_ipc(socket: &Path) -> DoctorShellProbe {
    let empty = |error: Option<String>| DoctorShellProbe {
        reachable: false,
        error,
        ipc_rtt_us: None,
        uptime_ms: None,
        rail_visible: None,
        rail_edge: None,
        rail_style: None,
        rail_show_telemetry: None,
        open_surfaces: Vec::new(),
        perf_mode: None,
        perf_auto: None,
        idle_inhibited: None,
        dnd_enabled: None,
        unread_notifications: None,
        active_theme_preset: None,
        dark_mode: None,
        locale: None,
        recording_active: None,
        tray_item_count: None,
        running_window_count: None,
        active_cast_count: None,
        active_cast_dynamic: None,
        overview_open: None,
    };
    let t0 = Instant::now();
    let res = tokio::time::timeout(
        IPC_PROBE_TIMEOUT,
        IpcClient::send_oneshot(socket, DaemonRequest::GetStateSnapshot),
    )
    .await;
    let rtt_us = u64::try_from(t0.elapsed().as_micros()).unwrap_or(u64::MAX);
    match res {
        Ok(Ok(DaemonResponse::StateSnapshot(snap))) => DoctorShellProbe {
            reachable: true,
            error: None,
            ipc_rtt_us: Some(rtt_us),
            uptime_ms: Some(snap.uptime_ms),
            rail_visible: Some(snap.rail_visible),
            rail_edge: Some(snap.rail_edge.as_slug().to_string()),
            rail_style: Some(snap.rail_style.as_slug().to_string()),
            rail_show_telemetry: Some(snap.rail_show_telemetry),
            open_surfaces: snap.open_surfaces,
            perf_mode: Some(snap.perf_mode.as_slug().to_string()),
            perf_auto: Some(snap.perf_auto),
            idle_inhibited: Some(snap.idle_inhibited),
            dnd_enabled: Some(snap.dnd_enabled),
            unread_notifications: Some(snap.unread_notifications),
            active_theme_preset: Some(snap.active_theme_preset),
            dark_mode: Some(snap.dark_mode),
            locale: Some(snap.locale.as_code().to_string()),
            recording_active: Some(snap.recording_active),
            tray_item_count: Some(snap.tray_item_count),
            running_window_count: Some(snap.running_window_count),
            active_cast_count: Some(snap.active_cast_count),
            active_cast_dynamic: Some(snap.active_cast_dynamic),
            overview_open: Some(snap.overview_open),
        },
        Ok(Ok(DaemonResponse::Error { message, .. })) => empty(Some(message)),
        Ok(Ok(_)) => empty(Some("unexpected daemon response".into())),
        Ok(Err(err)) => empty(Some(err.to_string())),
        Err(_) => empty(Some("IPC probe timed out".into())),
    }
}
