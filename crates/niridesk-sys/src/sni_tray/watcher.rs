//! Native `StatusNotifierWatcher` (`org.kde.*` and `org.freedesktop.*`) D-Bus service
//! and `StatusNotifierWatcherHandle` lifecycle controller.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::{RwLock, broadcast, watch};
use tokio::task::JoinSet;
use zbus::message::Header;
use zbus::object_server::SignalEmitter;
use zbus::{Connection, Proxy};

use super::icon_decode::{SniServiceAddress, parse_sni_service_registration};
use super::item_proxy::{SniItemClient, SniItemSnapshot};
use super::{
    SNI_ITEM_FDO_INTERFACE, SNI_ITEM_KDE_INTERFACE, SNI_WATCHER_FDO_BUS_NAME,
    SNI_WATCHER_KDE_BUS_NAME, SNI_WATCHER_OBJECT_PATH, SniError, next_stream_item,
};

// ============================================================================
// 3. `StatusNotifierWatcher` (`org.kde.*` & `org.freedesktop.*`) + Host Daemon
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SniWatcherEvent {
    ItemRegistered(String),
    ItemUnregistered(String),
    HostRegistered(String),
}

#[derive(Default)]
struct WatcherRegistry {
    /// Ordered list of active items preserving registration order.
    items: Vec<SniServiceAddress>,
    /// Additional external hosts (`niridesk-shell` itself is always a built-in host).
    hosts: HashSet<String>,
}

struct WatcherSharedState {
    registry: RwLock<WatcherRegistry>,
    items_tx: watch::Sender<Vec<String>>,
    event_tx: broadcast::Sender<SniWatcherEvent>,
}

impl WatcherSharedState {
    fn new() -> (
        Arc<Self>,
        watch::Receiver<Vec<String>>,
        broadcast::Receiver<SniWatcherEvent>,
    ) {
        let (items_tx, items_rx) = watch::channel(Vec::new());
        let (event_tx, event_rx) = broadcast::channel(128);
        let shared = Arc::new(Self {
            registry: RwLock::new(WatcherRegistry::default()),
            items_tx,
            event_tx,
        });
        (shared, items_rx, event_rx)
    }

    async fn registered_ids(&self) -> Vec<String> {
        let guard = self.registry.read().await;
        guard
            .items
            .iter()
            .map(|item| item.registered_id.clone())
            .collect()
    }

    async fn is_registered_sender(&self, sender: &str) -> bool {
        if sender.is_empty() {
            return false;
        }
        let guard = self.registry.read().await;
        guard
            .items
            .iter()
            .any(|it| it.bus_name == sender || it.unique_owner.as_deref() == Some(sender))
    }

    async fn register_item(
        &self,
        conn: &Connection,
        header: &Header<'_>,
        raw_service: &str,
    ) -> zbus::fdo::Result<()> {
        let sender_str = header.sender().map(|s| s.as_str());
        let mut addr = parse_sni_service_registration(raw_service, sender_str)
            .map_err(|e| zbus::fdo::Error::InvalidArgs(e.to_string()))?;

        // Resolve unique owner if the app registered a well-known name without a `:1.x` sender match.
        if addr.unique_owner.is_none()
            && let Ok(dbus) = zbus::fdo::DBusProxy::new(conn).await
            && let Ok(bus_name) = zbus::names::BusName::try_from(addr.bus_name.as_str())
            && let Ok(owner) = dbus.get_name_owner(bus_name).await
        {
            addr.unique_owner = Some(owner.to_string());
        }

        let reg_id = addr.registered_id.clone();
        let inserted = {
            let mut guard = self.registry.write().await;
            if let Some(existing) = guard
                .items
                .iter_mut()
                .find(|i| i.registered_id == addr.registered_id)
            {
                existing.unique_owner = addr.unique_owner;
                false
            } else {
                guard.items.push(addr);
                true
            }
        };

        if inserted {
            let snapshot = self.registered_ids().await;
            let _ = self.items_tx.send(snapshot);
            let _ = self
                .event_tx
                .send(SniWatcherEvent::ItemRegistered(reg_id.clone()));
            emit_watcher_item_registered(conn, &reg_id).await;
        }
        Ok(())
    }

    async fn register_host(
        &self,
        conn: &Connection,
        header: &Header<'_>,
        raw_service: &str,
    ) -> zbus::fdo::Result<()> {
        let host_id = if raw_service.trim().is_empty() {
            header
                .sender()
                .map(|s| s.to_string())
                .unwrap_or_else(|| "org.niridesk.StatusNotifierHost".to_string())
        } else {
            raw_service.trim().to_string()
        };

        let inserted = {
            let mut guard = self.registry.write().await;
            guard.hosts.insert(host_id.clone())
        };
        if inserted {
            let _ = self
                .event_tx
                .send(SniWatcherEvent::HostRegistered(host_id));
            emit_watcher_host_registered(conn).await;
        }
        Ok(())
    }

    async fn prune_disconnected_bus_name(&self, conn: &Connection, exited_name: &str) {
        if exited_name.is_empty() {
            return;
        }
        let mut removed_ids = Vec::new();
        {
            let mut guard = self.registry.write().await;
            let mut i = 0;
            while i < guard.items.len() {
                let matches_owner = guard.items[i].bus_name == exited_name
                    || guard.items[i].unique_owner.as_deref() == Some(exited_name);
                if matches_owner {
                    let removed = guard.items.remove(i);
                    removed_ids.push(removed.registered_id);
                } else {
                    i += 1;
                }
            }
            guard.hosts.remove(exited_name);
        }

        if !removed_ids.is_empty() {
            let snapshot = self.registered_ids().await;
            let _ = self.items_tx.send(snapshot);
            for id in removed_ids {
                let _ = self
                    .event_tx
                    .send(SniWatcherEvent::ItemUnregistered(id.clone()));
                emit_watcher_item_unregistered(conn, &id).await;
            }
        }
    }
}

struct KdeStatusNotifierWatcherObj {
    shared: Arc<WatcherSharedState>,
}

#[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
impl KdeStatusNotifierWatcherObj {
    async fn register_status_notifier_item(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] conn: &Connection,
        service: &str,
    ) -> zbus::fdo::Result<()> {
        self.shared.register_item(conn, &header, service).await
    }

    async fn register_status_notifier_host(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] conn: &Connection,
        service: &str,
    ) -> zbus::fdo::Result<()> {
        self.shared.register_host(conn, &header, service).await
    }

    #[zbus(property)]
    async fn registered_status_notifier_items(&self) -> Vec<String> {
        self.shared.registered_ids().await
    }

    #[zbus(property)]
    async fn is_status_notifier_host_registered(&self) -> bool {
        true
    }

    #[zbus(property)]
    async fn protocol_version(&self) -> i32 {
        0
    }

    #[zbus(signal)]
    async fn status_notifier_item_registered(
        emitter: &SignalEmitter<'_>,
        service: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn status_notifier_item_unregistered(
        emitter: &SignalEmitter<'_>,
        service: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn status_notifier_host_registered(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn status_notifier_host_unregistered(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

struct FdoStatusNotifierWatcherObj {
    shared: Arc<WatcherSharedState>,
}

#[zbus::interface(name = "org.freedesktop.StatusNotifierWatcher")]
impl FdoStatusNotifierWatcherObj {
    async fn register_status_notifier_item(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] conn: &Connection,
        service: &str,
    ) -> zbus::fdo::Result<()> {
        self.shared.register_item(conn, &header, service).await
    }

    async fn register_status_notifier_host(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] conn: &Connection,
        service: &str,
    ) -> zbus::fdo::Result<()> {
        self.shared.register_host(conn, &header, service).await
    }

    #[zbus(property)]
    async fn registered_status_notifier_items(&self) -> Vec<String> {
        self.shared.registered_ids().await
    }

    #[zbus(property)]
    async fn is_status_notifier_host_registered(&self) -> bool {
        true
    }

    #[zbus(property)]
    async fn protocol_version(&self) -> i32 {
        0
    }

    #[zbus(signal)]
    async fn status_notifier_item_registered(
        emitter: &SignalEmitter<'_>,
        service: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn status_notifier_item_unregistered(
        emitter: &SignalEmitter<'_>,
        service: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn status_notifier_host_registered(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn status_notifier_host_unregistered(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

async fn emit_watcher_item_registered(conn: &Connection, service: &str) {
    if let Ok(iface) = conn
        .object_server()
        .interface::<_, KdeStatusNotifierWatcherObj>(SNI_WATCHER_OBJECT_PATH)
        .await
    {
        let _ = KdeStatusNotifierWatcherObj::status_notifier_item_registered(
            iface.signal_emitter(),
            service,
        )
        .await;
        let _ = iface
            .get()
            .await
            .registered_status_notifier_items_changed(iface.signal_emitter())
            .await;
    }
    if let Ok(iface) = conn
        .object_server()
        .interface::<_, FdoStatusNotifierWatcherObj>(SNI_WATCHER_OBJECT_PATH)
        .await
    {
        let _ = FdoStatusNotifierWatcherObj::status_notifier_item_registered(
            iface.signal_emitter(),
            service,
        )
        .await;
        let _ = iface
            .get()
            .await
            .registered_status_notifier_items_changed(iface.signal_emitter())
            .await;
    }
}

async fn emit_watcher_item_unregistered(conn: &Connection, service: &str) {
    if let Ok(iface) = conn
        .object_server()
        .interface::<_, KdeStatusNotifierWatcherObj>(SNI_WATCHER_OBJECT_PATH)
        .await
    {
        let _ = KdeStatusNotifierWatcherObj::status_notifier_item_unregistered(
            iface.signal_emitter(),
            service,
        )
        .await;
        let _ = iface
            .get()
            .await
            .registered_status_notifier_items_changed(iface.signal_emitter())
            .await;
    }
    if let Ok(iface) = conn
        .object_server()
        .interface::<_, FdoStatusNotifierWatcherObj>(SNI_WATCHER_OBJECT_PATH)
        .await
    {
        let _ = FdoStatusNotifierWatcherObj::status_notifier_item_unregistered(
            iface.signal_emitter(),
            service,
        )
        .await;
        let _ = iface
            .get()
            .await
            .registered_status_notifier_items_changed(iface.signal_emitter())
            .await;
    }
}

async fn emit_watcher_host_registered(conn: &Connection) {
    if let Ok(iface) = conn
        .object_server()
        .interface::<_, KdeStatusNotifierWatcherObj>(SNI_WATCHER_OBJECT_PATH)
        .await
    {
        let _ = KdeStatusNotifierWatcherObj::status_notifier_host_registered(
            iface.signal_emitter(),
        )
        .await;
    }
    if let Ok(iface) = conn
        .object_server()
        .interface::<_, FdoStatusNotifierWatcherObj>(SNI_WATCHER_OBJECT_PATH)
        .await
    {
        let _ = FdoStatusNotifierWatcherObj::status_notifier_host_registered(
            iface.signal_emitter(),
        )
        .await;
    }
}

/// Active `StatusNotifierWatcher` + `StatusNotifierHost` daemon handle on a D-Bus session bus.
pub struct StatusNotifierWatcherHandle {
    conn: Connection,
    shared: Arc<WatcherSharedState>,
    items_rx: watch::Receiver<Vec<String>>,
    changes_rx: watch::Receiver<u64>,
    monitor_task: tokio::task::JoinHandle<()>,
    signal_task: tokio::task::JoinHandle<()>,
}

impl StatusNotifierWatcherHandle {
    /// Start `StatusNotifierWatcher` (`org.kde.StatusNotifierWatcher` +
    /// `org.freedesktop.StatusNotifierWatcher`) at `/StatusNotifierWatcher` on the session bus,
    /// register `org.kde.StatusNotifierHost-<pid>`, and monitor `NameOwnerChanged` disconnects.
    pub async fn start_session() -> Result<Self, SniError> {
        let conn = Connection::session().await?;
        Self::start_on_connection(conn).await
    }

    /// Start on an explicit `zbus::Connection` (supports isolated `dbus-daemon` tests as well as live session).
    pub async fn start_on_connection(conn: Connection) -> Result<Self, SniError> {
        let (shared, items_rx, _initial_ev_rx) = WatcherSharedState::new();

        conn.object_server()
            .at(
                SNI_WATCHER_OBJECT_PATH,
                KdeStatusNotifierWatcherObj {
                    shared: Arc::clone(&shared),
                },
            )
            .await?;
        conn.object_server()
            .at(
                SNI_WATCHER_OBJECT_PATH,
                FdoStatusNotifierWatcherObj {
                    shared: Arc::clone(&shared),
                },
            )
            .await?;

        // Request primary KDE watcher bus name and best-effort Freedesktop alias + Host names.
        conn.request_name(SNI_WATCHER_KDE_BUS_NAME).await?;
        let _ = conn.request_name(SNI_WATCHER_FDO_BUS_NAME).await;

        let pid = std::process::id();
        let kde_host = format!("org.kde.StatusNotifierHost-{pid}");
        let fdo_host = format!("org.freedesktop.StatusNotifierHost-{pid}");
        let _ = conn.request_name(kde_host.as_str()).await;
        let _ = conn.request_name(fdo_host.as_str()).await;
        emit_watcher_host_registered(&conn).await;

        let monitor_conn = conn.clone();
        let monitor_shared = Arc::clone(&shared);
        let monitor_task = tokio::spawn(async move {
            let Ok(dbus) = zbus::fdo::DBusProxy::new(&monitor_conn).await else {
                return;
            };
            let Ok(mut stream) = dbus.receive_name_owner_changed().await else {
                return;
            };
            while let Some(signal) = next_stream_item(&mut stream).await {
                let Ok(args) = signal.args() else {
                    continue;
                };
                let new_owner_empty = args
                    .new_owner()
                    .as_ref()
                    .is_none_or(|owner| owner.as_str().is_empty());
                if new_owner_empty {
                    monitor_shared
                        .prune_disconnected_bus_name(&monitor_conn, args.name().as_str())
                        .await;
                }
            }
        });

        let (changes_tx, changes_rx) = watch::channel(0_u64);
        let sig_conn = conn.clone();
        let sig_shared = Arc::clone(&shared);
        let sig_changes_tx = changes_tx.clone();
        let signal_task = tokio::spawn(async move {
            if let Ok(dbus_proxy) = Proxy::new(
                &sig_conn,
                "org.freedesktop.DBus",
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
            )
            .await
            {
                for iface in [SNI_ITEM_KDE_INTERFACE, SNI_ITEM_FDO_INTERFACE] {
                    let rule = format!("type='signal',interface='{iface}'");
                    let _ = dbus_proxy.call::<_, _, ()>("AddMatch", &(rule,)).await;
                }
            }
            let mut stream = zbus::MessageStream::from(&sig_conn);
            while let Some(msg_res) = next_stream_item(&mut stream).await {
                let Ok(msg) = msg_res else {
                    continue;
                };
                if msg.message_type() != zbus::message::Type::Signal {
                    continue;
                }
                let header = msg.header();
                let Some(iface) = header.interface().map(|i| i.as_str()) else {
                    continue;
                };
                if iface != SNI_ITEM_KDE_INTERFACE && iface != SNI_ITEM_FDO_INTERFACE {
                    continue;
                }
                let Some(member) = header.member().map(|m| m.as_str()) else {
                    continue;
                };
                if matches!(
                    member,
                    "NewIcon"
                        | "NewAttentionIcon"
                        | "NewOverlayIcon"
                        | "NewIconThemePath"
                        | "NewStatus"
                        | "NewTitle"
                        | "NewToolTip"
                        | "XAyatanaNewLabel"
                ) && let Some(sender) = header.sender().map(|s| s.as_str())
                    && sig_shared.is_registered_sender(sender).await
                {
                    let next = sig_changes_tx.borrow().wrapping_add(1);
                    let _ = sig_changes_tx.send(next);
                }
            }
        });

        Ok(Self {
            conn,
            shared,
            items_rx,
            changes_rx,
            monitor_task,
            signal_task,
        })
    }

    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    /// Watch channel yielding the live list of `RegisteredStatusNotifierItems`.
    pub fn watch_items(&self) -> watch::Receiver<Vec<String>> {
        self.items_rx.clone()
    }

    /// Watch channel incremented whenever a registered `StatusNotifierItem` emits
    /// `NewIcon`, `NewStatus`, `NewTitle`, `NewToolTip`, `NewIconThemePath`, or `XAyatanaNewLabel`.
    pub fn watch_item_updates(&self) -> watch::Receiver<u64> {
        self.changes_rx.clone()
    }

    /// Subscribe to individual `ItemRegistered` / `ItemUnregistered` / `HostRegistered` events.
    pub fn subscribe_events(&self) -> broadcast::Receiver<SniWatcherEvent> {
        self.shared.event_tx.subscribe()
    }

    /// Snapshot current registered SNI item addresses.
    pub async fn registered_items(&self) -> Vec<String> {
        self.shared.registered_ids().await
    }

    /// Fetch full metadata (`Id`, `Title`, `IconName`, `IconPixmap`, `ToolTip`, `Menu`, etc.)
    /// for all currently registered tray items concurrently with bounded per-item timeouts.
    pub async fn snapshot_all_items(&self, preferred_icon_px: u32) -> Vec<SniItemSnapshot> {
        let ids = self.registered_items().await;
        let total = ids.len();
        let mut set = JoinSet::new();
        for (idx, reg_id) in ids.into_iter().enumerate() {
            let conn = self.conn.clone();
            set.spawn(async move {
                let client = SniItemClient::from_registered_id(conn, &reg_id).ok()?;
                let res = tokio::time::timeout(
                    Duration::from_millis(800),
                    client.query_snapshot(preferred_icon_px),
                )
                .await
                .ok()?
                .ok()?;
                Some((idx, res))
            });
        }

        let mut ordered = vec![None; total];
        while let Some(res) = set.join_next().await {
            if let Ok(Some((idx, snap))) = res
                && idx < ordered.len()
            {
                ordered[idx] = Some(snap);
            }
        }
        ordered.into_iter().flatten().collect()
    }
}

impl Drop for StatusNotifierWatcherHandle {
    fn drop(&mut self) {
        self.monitor_task.abort();
        self.signal_task.abort();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let conn = self.conn.clone();
            handle.spawn(async move {
                if let Ok(dbus_proxy) = Proxy::new(
                    &conn,
                    "org.freedesktop.DBus",
                    "/org/freedesktop/DBus",
                    "org.freedesktop.DBus",
                )
                .await
                {
                    for iface in [SNI_ITEM_KDE_INTERFACE, SNI_ITEM_FDO_INTERFACE] {
                        let rule = format!("type='signal',interface='{iface}'");
                        let _ = dbus_proxy.call::<_, _, ()>("RemoveMatch", &(rule,)).await;
                    }
                }
            });
        }
    }
}

