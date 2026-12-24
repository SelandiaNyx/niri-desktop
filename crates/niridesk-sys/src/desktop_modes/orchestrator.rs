//! Async user-space coordinators for applying and restoring [`DesktopModeProfile`] transitions.
//!
//! - **What this file owns**: `apply_desktop_mode`, `restore_previous_desktop_mode`, bounded IPC
//!   snapshot query, and best-effort `PowerProfilesClient` D-Bus fallback when `niridesk-shell` is
//!   offline.
//! - **Explicitly does NOT own**: Mode definitions (`profiles.rs`), snapshot file primitives
//!   (`planner_io.rs`), or `niridesk-rgb` CLI spawning (`rgb_sync.rs`).
//! - **Fault-isolation boundary**: Every IPC/D-Bus call is bounded by `600ms`; missing daemons or
//!   PPD services emit non-fatal notes in `DesktopModeOutcome::warnings` without failing.

use std::path::Path;
use std::time::Duration;

use niridesk_ipc::{DaemonRequest, IpcClient, ShellStateSnapshot};

use super::planner_io::{
    clear_desktop_mode_snapshot_at, load_desktop_mode_snapshot_from, plan_desktop_mode_requests,
    read_json_default_bounded, save_desktop_mode_snapshot_to, sync_state_files_for_target,
};
use super::profiles::{
    DESKTOP_MODE_SNAPSHOT_FILENAME, DesktopModeOutcome, DesktopModeProfile, DesktopModeSnapshot,
};
#[cfg(not(test))]
use super::rgb_sync::sync_rgb_for_desktop_mode_best_effort;
use crate::apps_and_store::{MigratedNightLightState, MigratedPerformanceState};
use crate::db::state_root_dir;
use crate::dbus_services::PowerProfilesClient;

/// Per-request IPC timeout so an unresponsive daemon never stalls Studio UI feedback.
const IPC_CALL_TIMEOUT: Duration = Duration::from_millis(600);

async fn query_shell_snapshot(socket_path: &Path) -> Option<ShellStateSnapshot> {
    let resp = tokio::time::timeout(
        IPC_CALL_TIMEOUT,
        IpcClient::send_oneshot(socket_path, DaemonRequest::GetStateSnapshot),
    )
    .await
    .ok()?
    .ok()?;
    match resp {
        niridesk_ipc::DaemonResponse::StateSnapshot(snap) => Some(*snap),
        _ => None,
    }
}

async fn query_ppd_profile_best_effort() -> Option<String> {
    let client = tokio::time::timeout(IPC_CALL_TIMEOUT, PowerProfilesClient::connect_system())
        .await
        .ok()?
        .ok()?;
    tokio::time::timeout(IPC_CALL_TIMEOUT, client.active_profile())
        .await
        .ok()?
        .ok()
}

async fn set_ppd_profile_best_effort(profile: &str, warnings: &mut Vec<String>) {
    match tokio::time::timeout(IPC_CALL_TIMEOUT, PowerProfilesClient::connect_system()).await {
        Ok(Ok(client)) => {
            if let Err(err) = tokio::time::timeout(
                IPC_CALL_TIMEOUT,
                client.set_active_profile(profile),
            )
            .await
            .map_err(|_| "timeout".to_string())
            .and_then(|r| r.map_err(|e| e.to_string()))
            {
                warnings.push(format!("power profile '{profile}' skipped: {err}"));
            }
        }
        Ok(Err(err)) => warnings.push(format!("power-profiles-daemon unavailable: {err}")),
        Err(_) => warnings.push("power-profiles-daemon timed out".to_string()),
    }
}

/// Apply one curated [`DesktopModeProfile`] atomically in user-space (0 `sudo`).
///
/// - When no Undo snapshot exists yet, captures the true pre-mode baseline into
///   `desktop-mode-snapshot.json` (`0o600`, `O_NOFOLLOW`).
/// - When switching between modes (e.g. `Focus` -> `Gaming`), preserves the original baseline and
///   updates only `active_mode` so 1-click Undo always returns to the user's original desktop.
pub async fn apply_desktop_mode(
    socket_path: &Path,
    mode: DesktopModeProfile,
) -> Result<DesktopModeOutcome, String> {
    let state_dir = state_root_dir();
    let snap_path = state_dir.join(DESKTOP_MODE_SNAPSHOT_FILENAME);
    let mut warnings = Vec::new();

    let live_shell = query_shell_snapshot(socket_path).await;
    let daemon_online = live_shell.is_some();

    let (current_shell, disk_nl, existing_snap, disk_perf) = {
        let dir_c = state_dir.clone();
        let snap_p = snap_path.clone();
        let shell_opt = live_shell.clone();
        tokio::task::spawn_blocking(move || {
            let nl: MigratedNightLightState =
                read_json_default_bounded(&dir_c.join("night-light.json"));
            let perf: MigratedPerformanceState =
                read_json_default_bounded(&dir_c.join("performance.json"));
            let existing = load_desktop_mode_snapshot_from(&snap_p);
            let shell = shell_opt.unwrap_or_else(|| ShellStateSnapshot {
                perf_mode: perf.resolved_perf_mode(),
                perf_auto: perf.auto_dynamic,
                ..ShellStateSnapshot::default()
            });
            (shell, nl, existing, perf)
        })
        .await
        .map_err(|e| e.to_string())?
    };

    let next_snap = if let Some(prev) = existing_snap {
        DesktopModeSnapshot::next_for_mode(Some(prev), mode, &current_shell, &disk_nl, None)
    } else {
        let ppd_profile = query_ppd_profile_best_effort().await;
        let mut base_shell = current_shell.clone();
        if !daemon_online {
            base_shell.perf_mode = disk_perf.resolved_perf_mode();
            base_shell.perf_auto = disk_perf.auto_dynamic;
        }
        DesktopModeSnapshot::next_for_mode(None, mode, &base_shell, &disk_nl, ppd_profile)
    };

    {
        let p = snap_path.clone();
        let s = next_snap.clone();
        tokio::task::spawn_blocking(move || save_desktop_mode_snapshot_to(&p, &s))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?;
    }

    let target = mode.target_state();
    let mut applied_requests = 0_usize;

    if daemon_online {
        let requests = plan_desktop_mode_requests(&current_shell, Some(disk_nl.enabled), &target);
        for req in requests {
            match tokio::time::timeout(IPC_CALL_TIMEOUT, IpcClient::send_oneshot(socket_path, req))
                .await
            {
                Ok(Ok(niridesk_ipc::DaemonResponse::Error { code, message })) => {
                    warnings.push(format!("shell IPC error ({code:?}): {message}"));
                }
                Ok(Ok(_)) => applied_requests += 1,
                Ok(Err(err)) => warnings.push(format!("shell IPC failed: {err}")),
                Err(_) => warnings.push("shell IPC request timed out".to_string()),
            }
        }
    } else {
        warnings.push("niridesk-shell offline; applied state files and power profile".to_string());
        if let Some(perf) = target.perf_mode {
            set_ppd_profile_best_effort(perf.ppd_profile(), &mut warnings).await;
        }
    }

    {
        let dir_c = state_dir.clone();
        let sync_warn = tokio::task::spawn_blocking(move || {
            let mut w = Vec::new();
            sync_state_files_for_target(&dir_c, &target, &mut w);
            #[cfg(not(test))]
            let _ = sync_rgb_for_desktop_mode_best_effort(mode.as_slug());
            w
        })
        .await
        .map_err(|e| e.to_string())?;
        warnings.extend(sync_warn);
    }

    Ok(DesktopModeOutcome {
        active_mode: Some(mode),
        snapshot: Some(next_snap),
        applied_requests,
        daemon_online,
        warnings,
    })
}

/// Deterministically restore every toggle recorded in `desktop-mode-snapshot.json` and clear the
/// snapshot file (1-click Undo).
pub async fn restore_previous_desktop_mode(socket_path: &Path) -> Result<DesktopModeOutcome, String> {
    let state_dir = state_root_dir();
    let snap_path = state_dir.join(DESKTOP_MODE_SNAPSHOT_FILENAME);
    let mut warnings = Vec::new();

    let (snap, disk_nl) = {
        let dir_c = state_dir.clone();
        let p = snap_path.clone();
        tokio::task::spawn_blocking(move || {
            let nl: MigratedNightLightState =
                read_json_default_bounded(&dir_c.join("night-light.json"));
            (load_desktop_mode_snapshot_from(&p), nl)
        })
        .await
        .map_err(|e| e.to_string())?
    };

    let Some(saved) = snap else {
        return Ok(DesktopModeOutcome {
            active_mode: None,
            snapshot: None,
            applied_requests: 0,
            daemon_online: query_shell_snapshot(socket_path).await.is_some(),
            warnings: vec!["no active desktop mode snapshot to restore".to_string()],
        });
    };

    let target = saved.to_restore_target();
    let live_shell = query_shell_snapshot(socket_path).await;
    let daemon_online = live_shell.is_some();
    let mut applied_requests = 0_usize;

    if let Some(current_shell) = live_shell {
        let requests = plan_desktop_mode_requests(&current_shell, Some(disk_nl.enabled), &target);
        for req in requests {
            match tokio::time::timeout(IPC_CALL_TIMEOUT, IpcClient::send_oneshot(socket_path, req))
                .await
            {
                Ok(Ok(niridesk_ipc::DaemonResponse::Error { code, message })) => {
                    warnings.push(format!("shell IPC error ({code:?}): {message}"));
                }
                Ok(Ok(_)) => applied_requests += 1,
                Ok(Err(err)) => warnings.push(format!("shell IPC failed: {err}")),
                Err(_) => warnings.push("shell IPC request timed out".to_string()),
            }
        }
    } else {
        warnings.push("niridesk-shell offline; restored state files and power profile".to_string());
        let ppd = saved
            .power_profile
            .as_deref()
            .unwrap_or_else(|| saved.perf_mode.ppd_profile());
        set_ppd_profile_best_effort(ppd, &mut warnings).await;
    }

    let dir_c = state_dir;
    let p_clear = snap_path;
    let sync_warn = tokio::task::spawn_blocking(move || {
        let mut w = Vec::new();
        sync_state_files_for_target(&dir_c, &target, &mut w);
        if let Err(err) = clear_desktop_mode_snapshot_at(&p_clear) {
            w.push(format!("failed clearing desktop-mode-snapshot.json: {err}"));
        }
        #[cfg(not(test))]
        let _ = sync_rgb_for_desktop_mode_best_effort("undo");
        w
    })
    .await
    .map_err(|e| e.to_string())?;
    warnings.extend(sync_warn);

    Ok(DesktopModeOutcome {
        active_mode: None,
        snapshot: None,
        applied_requests,
        daemon_online,
        warnings,
    })
}
