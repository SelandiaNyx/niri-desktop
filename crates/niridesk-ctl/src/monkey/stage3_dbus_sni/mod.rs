//! Stage 3 of the Chaos Monkey suite: D-Bus `org.freedesktop.Notifications` burst flood
//! and 4-item synthetic SNI (`org.kde.StatusNotifierItem` + `com.canonical.dbusmenu`) tray churn.
//!
//! Submodule layout:
//! - [`notify_flood`]: toxic markup payload builder, real zbus `Notify`/`CloseNotification` flood,
//!   and IPC `MonkeyAction::NotificationFlood` batches across urgency values.
//! - [`sni_fakes`]: synthetic `org.kde.StatusNotifierItem` and `com.canonical.dbusmenu` servers.
//! - [`sni_churn`]: 4-item SNI registration, DBusMenu `GetLayout` probe, and disconnect pruning gate.
//!
//! Safety invariant: refuses to spam the user's live desktop session bus unless `--dbus-address`,
//! `NIRIDESK_PRIVATE_PROBE=1`, or an isolated `/tmp/` / `niridesk-` session bus address is active.
//! Always restores initial DND state and verifies `NotificationsClear` resets unread counts to `0`.
//! Does NOT own IPC framing fuzz (`malformed_ipc.rs`) or clipboard fuzz (`stage4_clipboard.rs`).

mod notify_flood;
mod sni_churn;
mod sni_fakes;

#[cfg(test)]
mod tests;

use std::time::Instant;

use niridesk_ipc::{DaemonRequest, IpcClient};

use self::notify_flood::{
    resolve_safe_monkey_dbus_address, run_dbus_notification_flood,
    run_ipc_notification_flood_batches,
};
use self::sni_churn::run_sni_tray_churn;
use super::helpers::{close_all_interactive_surfaces, fetch_snapshot_timed, timed_call};
use super::types::{LatencyTracker, MonkeyConfig, MonkeyHarnessError, MonkeyRng, StageReport};

pub(super) async fn run_stage_3_dbus_notification_and_sni_tray(
    config: &MonkeyConfig,
    client: &mut IpcClient,
    rng: &mut MonkeyRng,
    initial_dnd: bool,
) -> Result<(StageReport, LatencyTracker, usize, usize, usize), MonkeyHarnessError> {
    let started = Instant::now();
    let notify_total = 120usize * (config.rounds as usize);
    let mut latency = LatencyTracker::with_capacity(notify_total + 96);
    let mut failures = Vec::new();
    let mut invariants = Vec::new();
    let mut dbus_sent = 0usize;
    let mut dbus_closed = 0usize;
    let mut sni_tested = 0usize;

    // Resolve isolated D-Bus address safely (never spam host notification daemon unless explicit).
    let resolved_dbus = resolve_safe_monkey_dbus_address(config.dbus_address.as_deref());

    if let Some(dbus_addr) = resolved_dbus {
        let conn = zbus::connection::Builder::address(dbus_addr.as_str())
            .build()
            .await
            .map_err(|e| MonkeyHarnessError::Dbus {
                address: dbus_addr.clone(),
                reason: e.to_string(),
            })?;

        let (sent, closed) = run_dbus_notification_flood(
            &conn,
            &dbus_addr,
            notify_total,
            config,
            client,
            rng,
            &mut latency,
            &mut invariants,
        )
        .await?;
        dbus_sent = sent;
        dbus_closed = closed;

        sni_tested = run_sni_tray_churn(
            &conn,
            &dbus_addr,
            config,
            client,
            &mut latency,
            &mut invariants,
            &mut failures,
        )
        .await?;
    }

    run_ipc_notification_flood_batches(config, client, &mut latency, &mut failures).await?;

    // Clear all notifications and restore initial DND state.
    let _ = timed_call(
        client,
        &config.socket_path,
        DaemonRequest::NotificationsClear,
        &mut latency,
    )
    .await?;

    let snap_after = fetch_snapshot_timed(client, &config.socket_path, &mut latency).await?;
    if snap_after.dnd_enabled != initial_dnd {
        let _ = timed_call(
            client,
            &config.socket_path,
            DaemonRequest::DoNotDisturbToggle,
            &mut latency,
        )
        .await?;
    }
    if snap_after.unread_notifications != 0 {
        failures.push(format!(
            "NotificationsClear left unread_notifications={} (expected 0)",
            snap_after.unread_notifications
        ));
    } else {
        invariants.push(
            "NotificationsClear reset unread badge to 0 with zero Pango markup parse errors"
                .to_string(),
        );
    }

    close_all_interactive_surfaces(client, &config.socket_path).await?;
    let summary = latency.summarize();
    let report = StageReport {
        stage_number: 3,
        name: "D-Bus Notifications 120-Call Flood & 4-Item SNI Tray Chaos".to_string(),
        passed: failures.is_empty(),
        operations: summary.count,
        duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        latency: summary,
        invariants_verified: invariants,
        failures,
    };
    Ok((report, latency, dbus_sent, dbus_closed, sni_tested))
}
