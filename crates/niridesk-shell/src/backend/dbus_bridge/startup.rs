//! D-Bus bridge startup: Notifications server, SNI watcher, system clients, Polkit agent,
//! and timeout-bounded initial state hydration probes.

use std::env;
use std::sync::Arc;
use std::time::Duration;

use niridesk_sys::{
    BluetoothSnapshot, BluezClient, LogindManager, MprisController,
    PolkitAgentEvent, PolkitAgentRegistration, PowerProfilesClient, StatusNotifierWatcherHandle,
    UserDesktopState,
};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use super::network::NetworkFeed;
use super::notif_relay::spawn_notification_relay;
use super::{DBUS_OP_TIMEOUT, DbusBridge, DbusStartupOutputs};
use crate::backend::launchers::SessionLockerHandle;
use crate::backend::telemetry_workers::WirelessBatteryProber;
use crate::notifications_dbus::{
    DbusNotificationCommand, OutboundNotificationSignal, spawn_notifications_dbus_server,
};
use crate::state::{TrayPublication, UiEvent};

impl DbusBridge {
    /// Connect session/system D-Bus bridges respecting `ephemeral` and `host_safe_dbus` isolation.
    // One-shot startup wiring passes explicit isolation flags, handles, and task vec (8 args).
    #[allow(clippy::too_many_arguments)]
    pub(in crate::backend) async fn start(
        ephemeral: bool,
        host_safe_dbus: bool,
        user_state: &UserDesktopState,
        notif_sig_rx: mpsc::UnboundedReceiver<OutboundNotificationSignal>,
        locker: &SessionLockerHandle,
        wireless_prober: &WirelessBatteryProber,
        ui_tx: &mpsc::UnboundedSender<UiEvent>,
        bg_tasks: &mut Vec<JoinHandle<()>>,
    ) -> DbusStartupOutputs {
        // 1. Native `org.freedesktop.Notifications` D-Bus Server
        let (dbus_notif_tx, dbus_notif_rx) = mpsc::unbounded_channel::<DbusNotificationCommand>();
        let dbus_notif_conn = if host_safe_dbus {
            spawn_notifications_dbus_server(dbus_notif_tx, notif_sig_rx).await
        } else {
            None
        };
        bg_tasks.push(spawn_notification_relay(dbus_notif_rx, ui_tx.clone()));

        // 1B. Native Freedesktop & KDE `StatusNotifierWatcher` + `StatusNotifierHost`
        let sni_conn = if host_safe_dbus && env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some() {
            start_sni_watcher(ui_tx.clone(), bg_tasks).await
        } else {
            None
        };

        // 2. System D-Bus Clients (`NetworkManager`, `BlueZ`, `PowerProfiles`, `Logind`, `PolkitAgent`)
        let (bluez_client, ppd_client, logind_mgr, polkit_reg) = if !ephemeral {
            let bz = BluezClient::connect_system().await.ok();
            let ppd = PowerProfilesClient::connect_system().await.ok();
            let logind = LogindManager::connect_system().await.ok();
            let polkit =
                register_polkit_agent(&user_state.language.ui_language, ui_tx.clone(), bg_tasks)
                    .await;
            (bz, ppd, logind, polkit)
        } else {
            (None, None, None, None)
        };

        if let Some(ref logind) = logind_mgr
            && let Ok((mut sleep_rx, sleep_task)) = logind.subscribe_prepare_for_sleep().await
        {
            bg_tasks.push(sleep_task);
            let sleep_locker = locker.clone();
            bg_tasks.push(tokio::spawn(async move {
                while let Some(going_to_sleep) = sleep_rx.recv().await {
                    if going_to_sleep {
                        sleep_locker.spawn_detached();
                    }
                }
            }));
        }

        // 3. MPRIS Session Client
        let mpris_client = if !ephemeral {
            MprisController::connect_session().await.ok()
        } else {
            None
        };

        // Kick off initial non-blocking state probes so Quick Deck / Rail hydrate immediately.
        let nm_client = (!ephemeral).then(|| NetworkFeed::start(ui_tx.clone()));

        let (latest_bt_tx, latest_bt_rx) = watch::channel::<Option<BluetoothSnapshot>>(None);
        if let Some(ref bz) = bluez_client {
            let bz_c = bz.clone();
            let ui_c = ui_tx.clone();
            let bt_watch_tx = latest_bt_tx.clone();
            let bt_watch_rx = latest_bt_rx.clone();
            let prober_c = wireless_prober.clone();
            tokio::spawn(async move {
                match tokio::time::timeout(DBUS_OP_TIMEOUT, bz_c.snapshot()).await {
                    Ok(Ok(snap)) => {
                        bt_watch_tx.send_replace(Some(snap.clone()));
                        let _ = ui_c.send(UiEvent::BluetoothUpdated(snap));
                    }
                    _ => {
                        // BlueZ unavailable/timed out at startup: still probe UPower, sysfs, and Razer hidraw.
                        prober_c.trigger(&bt_watch_rx);
                    }
                }
            });
        } else if !ephemeral {
            wireless_prober.trigger(&latest_bt_rx);
        }

        if let Some(ref mp) = mpris_client {
            let mp_c = mp.clone();
            let ui_c = ui_tx.clone();
            tokio::spawn(async move {
                if let Ok(Ok(track)) =
                    tokio::time::timeout(DBUS_OP_TIMEOUT, mp_c.active_track()).await
                {
                    let _ = ui_c.send(UiEvent::MprisUpdated(track));
                }
            });
            if let Ok((mut mpris_rx, mpris_sig_task)) = mp.subscribe_active_track().await {
                bg_tasks.push(mpris_sig_task);
                let ui_mpris = ui_tx.clone();
                bg_tasks.push(tokio::spawn(async move {
                    while let Some(track) = mpris_rx.recv().await {
                        let _ = ui_mpris.send(UiEvent::MprisUpdated(track));
                    }
                }));
            }
        }

        DbusStartupOutputs {
            bridge: Self {
                dbus_notif_conn,
                sni_conn,
                nm_client,
                bluez_client,
                latest_bt_tx,
                latest_bt_rx,
                logind_mgr,
                logind_inhibit_guard: None,
                polkit_reg,
                mpris_client,
                ephemeral,
                ui_tx: ui_tx.clone(),
            },
            ppd_client,
        }
    }
}

async fn start_sni_watcher(
    ui_tx: mpsc::UnboundedSender<UiEvent>,
    bg_tasks: &mut Vec<JoinHandle<()>>,
) -> Option<zbus::Connection> {
    match tokio::time::timeout(DBUS_OP_TIMEOUT, StatusNotifierWatcherHandle::start_session()).await
    {
        Ok(Ok(watcher)) => {
            let conn = watcher.connection().clone();
            let mut items_rx = watcher.watch_items();
            let mut updates_rx = watcher.watch_item_updates();
            bg_tasks.push(tokio::spawn(async move {
                // A roster replacement can be coalesced into one watch notification, even
                // when the before/after addresses match. Rotate the Stage ID namespace
                // for that case, but keep ordinary icon and tooltip updates stable.
                let mut scope: Arc<str> = Arc::from(glib::uuid_string_random().as_str());
                if let Ok(initial) =
                    tokio::time::timeout(DBUS_OP_TIMEOUT, watcher.snapshot_pinned_items(24)).await
                    && !initial.is_empty()
                    && matches!(items_rx.has_changed(), Ok(false))
                {
                    let _ = ui_tx.send(UiEvent::TrayItemsUpdated(TrayPublication::new(
                        scope.clone(),
                        initial,
                    )));
                }
                loop {
                    let changed = tokio::select! {
                        biased;
                        res = items_rx.changed() => {
                            let _ = items_rx.borrow_and_update();
                            scope = Arc::from(glib::uuid_string_random().as_str());
                            res.is_ok()
                        }
                        res = updates_rx.changed() => {
                            let _ = updates_rx.borrow_and_update();
                            if res.is_ok() {
                                // Coalesce rapid NewIcon + NewToolTip + NewStatus bursts (e.g. Fcitx5 IM toggle).
                                tokio::time::sleep(Duration::from_millis(45)).await;
                                let _ = updates_rx.borrow_and_update();
                            }
                            res.is_ok()
                        }
                    };
                    if !changed {
                        break;
                    }
                    if let Ok(snaps) =
                        tokio::time::timeout(DBUS_OP_TIMEOUT, watcher.snapshot_pinned_items(24)).await
                        && matches!(items_rx.has_changed(), Ok(false))
                    {
                        let _ = ui_tx.send(UiEvent::TrayItemsUpdated(TrayPublication::new(
                            scope.clone(),
                            snaps,
                        )));
                    }
                }
            }));
            Some(conn)
        }
        Ok(Err(err)) => {
            tracing::debug!(?err, "StatusNotifierWatcher registration skipped");
            None
        }
        Err(_) => {
            tracing::debug!("StatusNotifierWatcher registration timed out");
            None
        }
    }
}

async fn register_polkit_agent(
    ui_language: &str,
    ui_tx: mpsc::UnboundedSender<UiEvent>,
    bg_tasks: &mut Vec<JoinHandle<()>>,
) -> Option<Arc<PolkitAgentRegistration>> {
    let sys_conn = tokio::time::timeout(DBUS_OP_TIMEOUT, zbus::Connection::system())
        .await
        .ok()?
        .ok()?;
    match tokio::time::timeout(
        DBUS_OP_TIMEOUT,
        PolkitAgentRegistration::register(sys_conn, ui_language),
    )
    .await
    {
        Ok(Ok((reg, mut polkit_rx))) => {
            bg_tasks.push(tokio::spawn(async move {
                while let Some(ev) = polkit_rx.recv().await {
                    match ev {
                        PolkitAgentEvent::BeginAuthentication(prompt) => {
                            let _ = ui_tx.send(UiEvent::PolkitPromptRequested(prompt));
                        }
                        PolkitAgentEvent::CancelAuthentication { cookie } => {
                            let _ = ui_tx.send(UiEvent::PolkitPromptCancelled(cookie));
                        }
                    }
                }
            }));
            Some(Arc::new(reg))
        }
        Ok(Err(err)) => {
            tracing::debug!(?err, "Polkit agent registration skipped");
            None
        }
        Err(_) => {
            tracing::debug!("Polkit agent registration timed out");
            None
        }
    }
}
