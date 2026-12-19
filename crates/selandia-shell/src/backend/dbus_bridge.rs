//! D-Bus session and system service bridge for `selandia-shell`.
//!
//! Owns all D-Bus protocol endpoints and client lifecycles on the Tokio runtime:
//! - Session `org.freedesktop.Notifications` server + notification ID / `sync_tag` relay
//! - Session Freedesktop & KDE `StatusNotifierWatcher` + 45ms burst-coalesced SNI tray updates
//!   and item/DBusMenu actions (`activate`, `secondary_activate`, `context_menu`, `scroll`, menu)
//! - System `NetworkManager` Wi-Fi radio/scan/connect/disconnect controls
//! - System `BlueZ` adapter/device controls + shared `watch` snapshot for wireless battery probing
//! - Session `MPRIS` media player playback control & active track queries
//! - System `systemd-logind` sleep preparation hook, idle/sleep inhibit guard, and power actions
//! - System `PolkitAgent` authentication registration, prompt forwarding, and cookie verification
//!
//! Explicitly does NOT own PipeWire audio, backlight/DDC-CI brightness, Wayland gamma/clipboard/idle
//! daemons (`audio_brightness.rs`, `telemetry_workers.rs`), wallpaper rendering (`wallpaper.rs`),
//! or child process spawning (`launchers.rs` handles `selandia-lock` via [`SessionLockerHandle`]).
//!
//! ## Safety & Degradation Boundaries
//! - Honors `ephemeral` and `host_safe_dbus` so isolated/nested test runs never hijack host D-Bus
//!   names or trigger destructive power actions (`PowerOff` / `Reboot` / `Logout` / `Suspend`).
//! - All D-Bus mutations degrade silently when a daemon is absent on a minimal Arch setup.

use std::collections::{HashMap, HashSet};
use std::env;
use std::sync::Arc;
use std::time::Duration;

use selandia_sys::{
    BluetoothSnapshot, BluezClient, InhibitGuard, LogindManager, MprisController,
    NetworkManagerClient, PolkitAgentEvent, PolkitAgentRegistration, PowerProfilesClient,
    SniItemClient, StatusNotifierWatcherHandle, UserDesktopState, authenticate_polkit_cookie,
};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use crate::notifications_dbus::{
    DbusNotificationCommand, OutboundNotificationSignal, spawn_notifications_dbus_server,
};
use crate::state::{BackendCommand, PowerActionKind, SecretBytes, UiEvent};

use super::launchers::SessionLockerHandle;
use super::telemetry_workers::WirelessBatteryProber;

/// Aggregated session/system D-Bus clients and watcher connections managed by the backend hub.
pub(super) struct DbusBridge {
    dbus_notif_conn: Option<zbus::Connection>,
    sni_conn: Option<zbus::Connection>,
    nm_client: Option<NetworkManagerClient>,
    bluez_client: Option<BluezClient>,
    latest_bt_tx: watch::Sender<Option<BluetoothSnapshot>>,
    latest_bt_rx: watch::Receiver<Option<BluetoothSnapshot>>,
    logind_mgr: Option<LogindManager>,
    logind_inhibit_guard: Option<InhibitGuard>,
    polkit_reg: Option<Arc<PolkitAgentRegistration>>,
    mpris_client: Option<MprisController>,
    ephemeral: bool,
    ui_tx: mpsc::UnboundedSender<UiEvent>,
}

/// Optional system clients initialized during D-Bus startup that belong to sibling modules.
pub(super) struct DbusStartupOutputs {
    pub(super) bridge: DbusBridge,
    pub(super) ppd_client: Option<PowerProfilesClient>,
}

impl DbusBridge {
    /// Connect session/system D-Bus bridges respecting `ephemeral` and `host_safe_dbus` isolation.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn start(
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
        let (nm_client, bluez_client, ppd_client, logind_mgr, polkit_reg) = if !ephemeral {
            let nm = NetworkManagerClient::connect_system().await.ok();
            let bz = BluezClient::connect_system().await.ok();
            let ppd = PowerProfilesClient::connect_system().await.ok();
            let logind = LogindManager::connect_system().await.ok();
            let polkit =
                register_polkit_agent(&user_state.language.ui_language, ui_tx.clone(), bg_tasks)
                    .await;
            (nm, bz, ppd, logind, polkit)
        } else {
            (None, None, None, None, None)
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
        let mpris_client = if host_safe_dbus {
            MprisController::connect_session().await.ok()
        } else {
            None
        };

        // Kick off initial non-blocking state probes so Quick Deck / Rail hydrate immediately.
        if let Some(ref nm) = nm_client {
            let nm_c = nm.clone();
            let ui_c = ui_tx.clone();
            tokio::spawn(async move {
                publish_network_snapshot(&nm_c, &ui_c).await;
            });
        }

        let (latest_bt_tx, latest_bt_rx) = watch::channel::<Option<BluetoothSnapshot>>(None);
        if let Some(ref bz) = bluez_client {
            let bz_c = bz.clone();
            let ui_c = ui_tx.clone();
            let bt_watch_tx = latest_bt_tx.clone();
            let bt_watch_rx = latest_bt_rx.clone();
            let prober_c = wireless_prober.clone();
            tokio::spawn(async move {
                match bz_c.snapshot().await {
                    Ok(snap) => {
                        bt_watch_tx.send_replace(Some(snap.clone()));
                        let _ = ui_c.send(UiEvent::BluetoothUpdated(snap));
                    }
                    Err(_) => {
                        // BlueZ unavailable at startup: still probe UPower, sysfs, and Razer hidraw.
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
                if let Ok(track) = mp_c.active_track().await {
                    let _ = ui_c.send(UiEvent::MprisUpdated(track));
                }
            });
            if !ephemeral
                && let Ok((mut mpris_rx, mpris_sig_task)) = mp.subscribe_active_track().await
            {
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

    pub(super) fn logind_cloned(&self) -> Option<LogindManager> {
        self.logind_mgr.clone()
    }

    pub(super) fn latest_bt_rx(&self) -> &watch::Receiver<Option<BluetoothSnapshot>> {
        &self.latest_bt_rx
    }

    pub(super) async fn set_wifi_enabled(&self, enabled: bool) {
        if let Some(ref nm) = self.nm_client {
            let _ = nm.set_wifi_enabled(enabled).await;
            publish_network_snapshot(nm, &self.ui_tx).await;
        } else {
            let _ = self.ui_tx.send(UiEvent::NetworkUpdated {
                status: None,
                access_points: Vec::new(),
            });
        }
    }

    pub(super) async fn request_wifi_scan(&self) {
        if let Some(ref nm) = self.nm_client {
            let _ = nm.request_wifi_scan().await;
            publish_network_snapshot(nm, &self.ui_tx).await;
        } else {
            // Clear `wifi_scanning` cleanly when NetworkManager is absent (`iwd`/`systemd-networkd`).
            let _ = self.ui_tx.send(UiEvent::NetworkUpdated {
                status: None,
                access_points: Vec::new(),
            });
        }
    }

    pub(super) async fn connect_wifi(&self, ssid: &str) {
        if let Some(ref nm) = self.nm_client {
            if let Err(err) = nm.connect_wifi(ssid, None).await {
                tracing::debug!(?err, ssid, "QuickDeck open/saved Wi-Fi connect failed");
                let _ = self
                    .ui_tx
                    .send(UiEvent::WifiConnectNeedsAuth(ssid.to_string()));
            }
            publish_network_snapshot(nm, &self.ui_tx).await;
        }
    }

    pub(super) async fn disconnect_wifi(&self) {
        if let Some(ref nm) = self.nm_client {
            let _ = nm.disconnect_wifi().await;
            publish_network_snapshot(nm, &self.ui_tx).await;
        }
    }

    pub(super) async fn refresh_network(&self) {
        if let Some(ref nm) = self.nm_client {
            publish_network_snapshot(nm, &self.ui_tx).await;
        }
    }

    pub(super) async fn set_bluetooth_powered(&self, powered: bool) {
        if let Some(ref bz) = self.bluez_client {
            let _ = bz.set_powered(powered).await;
            self.refresh_and_publish_bluetooth(bz).await;
        } else {
            let _ = self
                .ui_tx
                .send(UiEvent::BluetoothUpdated(BluetoothSnapshot::default()));
        }
    }

    pub(super) async fn refresh_bluetooth(&self) {
        if let Some(ref bz) = self.bluez_client {
            self.refresh_and_publish_bluetooth(bz).await;
        }
    }

    pub(super) async fn set_bluetooth_device_connected(&self, object_path: &str, connect: bool) {
        if let Some(ref bz) = self.bluez_client {
            if connect {
                let _ = bz.connect_device(object_path).await;
            } else {
                let _ = bz.disconnect_device(object_path).await;
            }
            self.refresh_and_publish_bluetooth(bz).await;
        }
    }

    async fn refresh_and_publish_bluetooth(&self, bz: &BluezClient) {
        if let Ok(snap) = bz.snapshot().await {
            self.latest_bt_tx.send_replace(Some(snap.clone()));
            let _ = self.ui_tx.send(UiEvent::BluetoothUpdated(snap));
        }
    }

    pub(super) async fn set_idle_inhibit_guard(&mut self, inhibited: bool) {
        if !inhibited {
            self.logind_inhibit_guard = None;
        } else if self.logind_inhibit_guard.is_none()
            && let Some(ref lg) = self.logind_mgr
        {
            self.logind_inhibit_guard = lg
                .inhibit_idle_sleep("selandia-shell", "User enabled Stay-Awake mode")
                .await
                .ok();
        }
    }

    pub(super) async fn media_control(&self, command: selandia_ipc::MediaCommand) {
        if let Some(ref mp) = self.mpris_client {
            let ok = mp.dispatch(command, None).await.is_ok();
            // Brief settle for MPRIS player to flip PlaybackStatus / Metadata before OSD snapshot.
            if ok {
                tokio::time::sleep(Duration::from_millis(55)).await;
            }
            if let Ok(track) = mp.active_track().await {
                if ok
                    && let Some(ref info) = track
                {
                    let _ = self.ui_tx.send(UiEvent::ShowOsd(
                        selandia_ipc::OsdPayload::MediaPlayback {
                            title: if info.title.is_empty() {
                                info.player_identity.clone()
                            } else {
                                info.title.clone()
                            },
                            artist: info.artist.clone(),
                            playing: info.status == selandia_sys::MprisPlaybackStatus::Playing,
                        },
                    ));
                }
                let _ = self.ui_tx.send(UiEvent::MprisUpdated(track));
            }
        }
    }

    pub(super) async fn refresh_mpris(&self) {
        if let Some(ref mp) = self.mpris_client
            && let Ok(track) = mp.active_track().await
        {
            let _ = self.ui_tx.send(UiEvent::MprisUpdated(track));
        }
    }

    /// Dispatch an SNI system tray or DBusMenu command onto a short-lived Tokio task.
    pub(super) fn handle_tray_command(&self, cmd: BackendCommand) {
        let Some(ref conn) = self.sni_conn else {
            return;
        };
        let c = conn.clone();
        match cmd {
            BackendCommand::TrayActivate {
                registered_id,
                x,
                y,
            } => {
                spawn_sni_item_action(c, registered_id, move |client| async move {
                    let _ = client.activate(x, y).await;
                });
            }
            BackendCommand::TraySecondaryActivate {
                registered_id,
                x,
                y,
            } => {
                spawn_sni_item_action(c, registered_id, move |client| async move {
                    let _ = client.secondary_activate(x, y).await;
                });
            }
            BackendCommand::TrayContextMenu {
                registered_id,
                x,
                y,
            } => {
                spawn_sni_item_action(c, registered_id, move |client| async move {
                    let _ = client.context_menu(x, y).await;
                });
            }
            BackendCommand::TrayScroll {
                registered_id,
                delta,
                orientation,
            } => {
                spawn_sni_item_action(c, registered_id, move |client| async move {
                    let _ = client.scroll(delta, orientation).await;
                });
            }
            BackendCommand::TrayFetchMenu {
                registered_id,
                menu_path,
                x,
                y,
            } => {
                let ui_m = self.ui_tx.clone();
                tokio::spawn(async move {
                    if let Ok(client) = SniItemClient::from_registered_id(c, &registered_id) {
                        let fetched = match client.menu_client(&menu_path) {
                            Ok(menu_client) => menu_client.fetch_full_menu().await.ok(),
                            Err(_) => None,
                        };
                        if let Some((_rev, root)) = fetched
                            && !root.children.is_empty()
                        {
                            let _ = ui_m.send(UiEvent::TrayMenuFetched {
                                registered_id,
                                menu_path,
                                root,
                            });
                        } else {
                            // Fallback to native SNI `ContextMenu(x, y)` for Qt/Electron/Wine apps
                            // whose DBusMenu endpoint errors or returns an empty root.
                            let _ = client.context_menu(x, y).await;
                        }
                    }
                });
            }
            BackendCommand::TrayMenuClick {
                registered_id,
                menu_path,
                item_id,
            } => {
                tokio::spawn(async move {
                    if let Ok(client) = SniItemClient::from_registered_id(c, &registered_id)
                        && let Ok(menu_client) = client.menu_client(&menu_path)
                    {
                        let _ = menu_client.click_item(item_id).await;
                    }
                });
            }
            _ => {}
        }
    }

    pub(super) async fn execute_power(
        &self,
        kind: PowerActionKind,
        locker: &SessionLockerHandle,
    ) {
        if self.ephemeral {
            tracing::info!(
                ?kind,
                "ephemeral mode: skipping destructive power action"
            );
            return;
        }
        match kind {
            PowerActionKind::Lock => {
                locker.spawn_detached();
            }
            PowerActionKind::Suspend => {
                let locker_c = locker.clone();
                let lg_opt = self.logind_mgr.clone();
                tokio::spawn(async move {
                    locker_c.spawn_detached();
                    // Allow `selandia-lock` time to grab its Wayland session-lock surface before
                    // systemd-logind freezes userspace tasks for S3/s2idle suspend.
                    tokio::time::sleep(Duration::from_millis(120)).await;
                    if let Some(ref lg) = lg_opt {
                        let _ = lg.suspend().await;
                    }
                });
            }
            PowerActionKind::Logout => {
                if let Some(ref lg) = self.logind_mgr {
                    let _ = lg.terminate_current_session().await;
                }
            }
            PowerActionKind::Reboot => {
                if let Some(ref lg) = self.logind_mgr {
                    let _ = lg.reboot().await;
                }
            }
            PowerActionKind::PowerOff => {
                if let Some(ref lg) = self.logind_mgr {
                    let _ = lg.power_off().await;
                }
            }
        }
    }

    pub(super) fn authenticate_polkit(
        &self,
        username: String,
        cookie: String,
        password: SecretBytes,
    ) {
        let ui_tx_pk = self.ui_tx.clone();
        let reg_opt = self.polkit_reg.clone();
        tokio::spawn(async move {
            let cookie_clone = cookie.clone();
            match authenticate_polkit_cookie(&username, &cookie, password.into_vec()).await {
                Ok(outcome) => {
                    if outcome.authorized
                        && let Some(ref reg) = reg_opt
                    {
                        reg.complete_authentication(&cookie_clone).await;
                    }
                    let err_msg = if outcome.authorized {
                        None
                    } else {
                        outcome.error_messages.first().cloned()
                    };
                    let _ = ui_tx_pk.send(UiEvent::PolkitAuthFinished {
                        cookie: cookie_clone,
                        authorized: outcome.authorized,
                        error_message: err_msg,
                    });
                }
                Err(err) => {
                    let _ = ui_tx_pk.send(UiEvent::PolkitAuthFinished {
                        cookie: cookie_clone,
                        authorized: false,
                        error_message: Some(err.to_string()),
                    });
                }
            }
        });
    }

    pub(super) fn cancel_polkit(&self, cookie: String) {
        if let Some(ref reg) = self.polkit_reg {
            let reg_c = Arc::clone(reg);
            tokio::spawn(async move {
                reg_c.cancel_authentication(&cookie).await;
            });
        }
    }

    /// Release all owned D-Bus connections, guards, and registrations during clean shutdown.
    pub(super) fn shutdown_drop(&mut self) {
        drop(self.logind_inhibit_guard.take());
        drop(self.polkit_reg.take());
        drop(self.sni_conn.take());
        drop(self.dbus_notif_conn.take());
    }
}

fn spawn_sni_item_action<F, Fut>(conn: zbus::Connection, registered_id: String, op: F)
where
    F: FnOnce(SniItemClient) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    tokio::spawn(async move {
        if let Ok(client) = SniItemClient::from_registered_id(conn, &registered_id) {
            op(client).await;
        }
    });
}

async fn publish_network_snapshot(
    nm: &NetworkManagerClient,
    ui_tx: &mpsc::UnboundedSender<UiEvent>,
) {
    let status = nm.status().await.ok();
    let access_points = nm.list_access_points().await.unwrap_or_default();
    let _ = ui_tx.send(UiEvent::NetworkUpdated {
        status,
        access_points,
    });
}

fn spawn_notification_relay(
    mut dbus_notif_rx: mpsc::UnboundedReceiver<DbusNotificationCommand>,
    ui_tx: mpsc::UnboundedSender<UiEvent>,
) -> JoinHandle<()> {
    let mut next_id: u32 = 1;
    let mut sync_tag_ids: HashMap<String, u32> = HashMap::new();
    let mut active_ids: HashSet<u32> = HashSet::new();
    tokio::spawn(async move {
        while let Some(cmd) = dbus_notif_rx.recv().await {
            match cmd {
                DbusNotificationCommand::Notify { payload, reply_tx } => {
                    let assigned = if payload.replaces_id != 0 {
                        payload.replaces_id
                    } else if let Some(ref tag) = payload.sync_tag
                        && let Some(&prev) = sync_tag_ids.get(tag)
                    {
                        prev
                    } else {
                        let id = next_id;
                        next_id = next_id.wrapping_add(1).max(1);
                        if let Some(ref tag) = payload.sync_tag {
                            if sync_tag_ids.len() >= 256 {
                                sync_tag_ids.clear();
                            }
                            sync_tag_ids.insert(tag.clone(), id);
                        }
                        id
                    };
                    if active_ids.len() >= 1024 {
                        active_ids.clear();
                    }
                    active_ids.insert(assigned);
                    let _ = reply_tx.send(assigned);
                    let _ = ui_tx.send(UiEvent::DbusNotificationArrived {
                        notif: payload,
                        assigned_id: assigned,
                    });
                }
                DbusNotificationCommand::Close { id, reply_tx } => {
                    let existed = active_ids.remove(&id);
                    let _ = reply_tx.send(existed);
                    if existed {
                        let _ = ui_tx.send(UiEvent::DbusNotificationCloseRequested(id));
                    }
                }
            }
        }
    })
}

async fn start_sni_watcher(
    ui_tx: mpsc::UnboundedSender<UiEvent>,
    bg_tasks: &mut Vec<JoinHandle<()>>,
) -> Option<zbus::Connection> {
    match StatusNotifierWatcherHandle::start_session().await {
        Ok(watcher) => {
            let conn = watcher.connection().clone();
            let mut items_rx = watcher.watch_items();
            let mut updates_rx = watcher.watch_item_updates();
            bg_tasks.push(tokio::spawn(async move {
                let initial = watcher.snapshot_all_items(24).await;
                if !initial.is_empty() {
                    let _ = ui_tx.send(UiEvent::TrayItemsUpdated(initial));
                }
                loop {
                    let changed = tokio::select! {
                        res = items_rx.changed() => {
                            let _ = items_rx.borrow_and_update();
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
                    let snaps = watcher.snapshot_all_items(24).await;
                    let _ = ui_tx.send(UiEvent::TrayItemsUpdated(snaps));
                }
            }));
            Some(conn)
        }
        Err(err) => {
            tracing::debug!(?err, "StatusNotifierWatcher registration skipped");
            None
        }
    }
}

async fn register_polkit_agent(
    ui_language: &str,
    ui_tx: mpsc::UnboundedSender<UiEvent>,
    bg_tasks: &mut Vec<JoinHandle<()>>,
) -> Option<Arc<PolkitAgentRegistration>> {
    let sys_conn = zbus::Connection::system().await.ok()?;
    match PolkitAgentRegistration::register(sys_conn, ui_language).await {
        Ok((reg, mut polkit_rx)) => {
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
        Err(err) => {
            tracing::debug!(?err, "Polkit agent registration skipped");
            None
        }
    }
}
