//! Stage 3 SNI system tray registration & disconnect churn harness.
//!
//! Spawns 4 synthetic `org.kde.StatusNotifierItem` + `com.canonical.dbusmenu` bus connections
//! (covering pixmap-only and themed icons), registers them with `org.kde.StatusNotifierWatcher`,
//! exercises `com.canonical.dbusmenu.GetLayout`, verifies `snapshot.tray_item_count` rises by at
//! least 4, then closes all 4 connections and verifies `NameOwnerChanged` prunes the count cleanly
//! back to baseline.
//!
//! Does NOT own the synthetic D-Bus interface definitions (`sni_fakes.rs`) or notification flood
//! logic (`notify_flood.rs`).

use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::time::{Duration, Instant};

use niridesk_ipc::IpcClient;
use zbus::{Connection, Proxy};

use super::super::helpers::fetch_snapshot_timed;
use super::super::types::{LatencyTracker, MonkeyConfig, MonkeyHarnessError};
use super::sni_fakes::{SyntheticDbusMenu, SyntheticSniItem};

pub(super) const SNI_SPECS: [(&str, &str, [u8; 4]); 4] = [
    ("Fcitx5", "", [255, 0x39, 0xC5, 0xBB]),
    ("Tailscale", "", [255, 0x38, 0xBD, 0xF8]),
    ("Steam", "applications-games-symbolic", [255, 0xFF, 0x4D, 0x97]),
    ("PipeWire", "audio-speakers-symbolic", [255, 0x34, 0xD3, 0x99]),
];

/// Register 4 synthetic SNI items, wait for watcher ingestion, drop all 4 connections, and verify
/// `NameOwnerChanged` prunes `snapshot.tray_item_count` back to its pre-test baseline.
///
/// Returns the number of items successfully registered with `StatusNotifierWatcher`.
pub(super) async fn run_sni_tray_churn(
    services: &super::session::Services,
    config: &MonkeyConfig,
    client: &mut IpcClient,
    latency: &mut LatencyTracker,
    invariants: &mut Vec<String>,
    failures: &mut Vec<String>,
) -> Result<usize, MonkeyHarnessError> {
    let conn = &services.connection;
    let dbus_addr = services.address.as_str();
    let baseline_tray = fetch_snapshot_timed(client, &config.socket_path, latency)
        .await?
        .tray_item_count;

    let mut sni_conns: Vec<Connection> = Vec::with_capacity(SNI_SPECS.len());
    let mut sni_reg_ok = true;
    let mut sni_tested = 0usize;

    for (idx, (title, icon_name, argb_color)) in SNI_SPECS.into_iter().enumerate() {
        let item = SyntheticSniItem::new(idx, title, icon_name, argb_color);
        let menu = SyntheticDbusMenu {
            title: title.to_string(),
            clicks: Arc::new(AtomicUsize::new(0)),
        };
        let item_conn = tokio::time::timeout(
            Duration::from_secs(3),
            zbus::connection::Builder::address(dbus_addr)
                .method_timeout(Duration::from_secs(3))
                .serve_at("/StatusNotifierItem", item)
                .serve_at("/MenuBar", menu)
                .build(),
        )
        .await
        .map_err(|_| MonkeyHarnessError::Isolation)?
        .map_err(|e| MonkeyHarnessError::Dbus {
            address: dbus_addr.to_string(),
            reason: format!("spawn synthetic SNI connection #{idx} failed: {e}"),
        })?;

        services.verify(&item_conn).await?;
        let reg_started = Instant::now();
        let watcher_proxy = Proxy::new(
            &item_conn,
            services.watcher.as_str(),
            "/StatusNotifierWatcher",
            "org.kde.StatusNotifierWatcher",
        )
        .await;

        match watcher_proxy {
            Ok(proxy) => {
                if let Err(err) = proxy
                    .call::<_, _, ()>("RegisterStatusNotifierItem", &("/StatusNotifierItem",))
                    .await
                {
                    sni_reg_ok = false;
                    failures.push(format!(
                        "SNI Tray Chaos: RegisterStatusNotifierItem #{idx} ({title}) failed: {err}"
                    ));
                } else {
                    latency.record_named("D-Bus.RegisterStatusNotifierItem", reg_started.elapsed());
                    sni_tested += 1;
                }
            }
            Err(err) => {
                sni_reg_ok = false;
                failures.push(format!(
                    "SNI Tray Chaos: failed building StatusNotifierWatcher proxy #{idx}: {err}"
                ));
            }
        }

        // Exercise `com.canonical.dbusmenu.GetLayout` over the bus on `/MenuBar`.
        if let Some(unique) = item_conn.unique_name().map(|n| n.as_str().to_string()) {
            let _ = conn
                .call_method(
                    Some(unique.as_str()),
                    "/MenuBar",
                    Some("com.canonical.dbusmenu"),
                    "GetLayout",
                    &(0_i32, -1_i32, Vec::<String>::new()),
                )
                .await;
        }

        sni_conns.push(item_conn);
    }

    if sni_reg_ok {
        let expected_min = baseline_tray.saturating_add(4);
        let mut observed_tray = baseline_tray;
        for _ in 0..40 {
            let snap = fetch_snapshot_timed(client, &config.socket_path, latency).await?;
            observed_tray = snap.tray_item_count;
            if observed_tray >= expected_min {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        if observed_tray < 4 || observed_tray < expected_min {
            failures.push(format!(
                "SNI Tray Chaos: expected snapshot.tray_item_count >= {expected_min} after registering 4 StatusNotifierItem + DBusMenu objects, got {observed_tray}"
            ));
        }
    }

    // Drop all 4 synthetic SNI bus connections and assert `NameOwnerChanged` prunes back to baseline.
    for item_conn in sni_conns {
        let _ = item_conn.close().await;
    }

    if sni_reg_ok {
        let mut settled_tray = u32::MAX;
        for _ in 0..40 {
            let snap = fetch_snapshot_timed(client, &config.socket_path, latency).await?;
            settled_tray = snap.tray_item_count;
            if settled_tray == baseline_tray {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        if settled_tray != baseline_tray {
            failures.push(format!(
                "SNI Tray Chaos: after dropping 4 SNI bus connections, snapshot.tray_item_count settled at {settled_tray} instead of baseline {baseline_tray}"
            ));
        } else {
            invariants.push(format!(
                "Registered 4 synthetic org.kde.StatusNotifierItem + com.canonical.dbusmenu objects with ARGB32 IconPixmap bytes (tray_item_count >= {}), dropped connections, and verified NameOwnerChanged pruned tray_item_count cleanly back to {baseline_tray}",
                baseline_tray.saturating_add(4)
            ));
        }
    }

    Ok(sni_tested)
}
