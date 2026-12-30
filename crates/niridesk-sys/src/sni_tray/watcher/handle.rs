//! Lifecycle handle for the session `StatusNotifierWatcher` + `StatusNotifierHost` daemon.
//!
//! Tracks `NameOwnerChanged` transfers and disconnects and verifies SNI update signals,
//! exposes watch/broadcast channels, and fetches bounded concurrent item snapshots.
//! Does NOT define D-Bus interface schemas or registry eviction rules.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{broadcast, watch};
use tokio::task::JoinSet;
use zbus::{Connection, Proxy};

use super::super::item_proxy::{SniItemClient, SniItemSnapshot};
use super::super::{
    SNI_ITEM_FDO_INTERFACE, SNI_ITEM_KDE_INTERFACE, SNI_WATCHER_FDO_BUS_NAME,
    SNI_WATCHER_KDE_BUS_NAME, SNI_WATCHER_OBJECT_PATH, SniError, next_stream_item,
};
use super::dbus_ifaces::{
    FdoStatusNotifierWatcherObj, KdeStatusNotifierWatcherObj, emit_watcher_host_registered,
};
use super::registry::{SniWatcherEvent, WatcherSharedState};

const MAX_CONCURRENT_SNAPSHOT_QUERIES: usize = 16;
const ITEM_SNAPSHOT_TIMEOUT: Duration = Duration::from_millis(800);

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
    /// Bounded internal D-Bus timeout for standalone session connect and watcher registration.
    pub(in crate::sni_tray) const STARTUP_DBUS_TIMEOUT: Duration = Duration::from_secs(5);

    pub(in crate::sni_tray) async fn with_startup_timeout<T, F>(
        deadline: tokio::time::Instant,
        timeout: Duration,
        context: &str,
        fut: F,
    ) -> Result<T, SniError>
    where
        F: std::future::Future<Output = Result<T, zbus::Error>>,
    {
        match tokio::time::timeout_at(deadline, fut).await {
            Ok(Ok(val)) => Ok(val),
            Ok(Err(err)) => Err(SniError::Zbus(err)),
            Err(_) => Err(SniError::Fdo(zbus::fdo::Error::Timeout(format!(
                "{context} timed out after {}ms",
                timeout.as_millis()
            )))),
        }
    }

    /// Start `StatusNotifierWatcher` (`org.kde.StatusNotifierWatcher` +
    /// `org.freedesktop.StatusNotifierWatcher`) at `/StatusNotifierWatcher` on the session bus,
    /// register `org.kde.StatusNotifierHost-<pid>`, and monitor transfers and disconnects.
    ///
    /// Enforces a shared internal [`Self::STARTUP_DBUS_TIMEOUT`] (5 s) across session connect,
    /// object serving, bus name acquisition, and host signal emission so standalone callers never
    /// hang indefinitely.
    pub async fn start_session() -> Result<Self, SniError> {
        let timeout = Self::STARTUP_DBUS_TIMEOUT;
        let deadline = tokio::time::Instant::now() + timeout;
        let conn = Self::with_startup_timeout(
            deadline,
            timeout,
            "StatusNotifierWatcher session bus connect",
            Connection::session(),
        )
        .await?;
        Self::start_on_connection_until(conn, deadline, timeout).await
    }

    /// Start on an explicit `zbus::Connection` (supports isolated `dbus-daemon` tests as well as live session).
    pub async fn start_on_connection(conn: Connection) -> Result<Self, SniError> {
        let timeout = Self::STARTUP_DBUS_TIMEOUT;
        let deadline = tokio::time::Instant::now() + timeout;
        Self::start_on_connection_until(conn, deadline, timeout).await
    }

    async fn start_on_connection_until(
        conn: Connection,
        deadline: tokio::time::Instant,
        timeout: Duration,
    ) -> Result<Self, SniError> {
        let (shared, items_rx, _initial_ev_rx) = WatcherSharedState::new();

        // Subscribe before exporting either watcher name. Otherwise an application can
        // register and transfer a name before the monitor task first gets scheduled.
        let mut stream = Self::with_startup_timeout(
            deadline,
            timeout,
            "StatusNotifierWatcher ownership subscription",
            async {
                let bus = zbus::fdo::DBusProxy::new(&conn).await?;
                bus.receive_name_owner_changed().await
            },
        )
        .await?;

        // Bound `object_server().at(...)`, `request_name(...)`, and initial signal emission under
        // the shared startup deadline before spawning background tasks (zero leaked tasks on timeout).
        Self::with_startup_timeout(
            deadline,
            timeout,
            "StatusNotifierWatcher D-Bus registration",
            async {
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
                Ok::<(), zbus::Error>(())
            },
        )
        .await?;

        let monitor_conn = conn.clone();
        let monitor_shared = Arc::clone(&shared);
        let monitor_task = tokio::spawn(async move {
            while let Some(signal) = next_stream_item(&mut stream).await {
                let Ok(args) = signal.args() else {
                    continue;
                };
                // A direct replacement has both old and new owners. Only the departed
                // exporter's registration belongs to this signal.
                if let Some(owner) = args.old_owner().as_ref() {
                    monitor_shared
                        .owner_departed(
                            &monitor_conn,
                            args.name().as_str(),
                            owner.as_str(),
                            args.new_owner()
                                .as_ref()
                                .is_none_or(|next| next.as_str().is_empty()),
                        )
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
                    && let Some(path) = header.path()
                    && sig_shared.is_registered_signal(sender, path.as_str()).await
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
    /// for all currently registered tray items with bounded concurrency and per-item timeouts.
    pub async fn snapshot_all_items(&self, preferred_icon_px: u32) -> Vec<SniItemSnapshot> {
        let mut snapshots = self.snapshot_pinned_items(preferred_icon_px).await;
        // Preserve the public registration IDs for existing watcher consumers.
        for item in &mut snapshots {
            item.registered_id = format!("{}{}", item.bus_name, item.object_path);
        }
        snapshots
    }

    /// Fetch via unique destinations. The Shell uses these same addresses as its GTK/Stage
    /// action IDs, so a replacement owner cannot inherit a previously rendered icon.
    pub async fn snapshot_pinned_items(&self, preferred_icon_px: u32) -> Vec<SniItemSnapshot> {
        let icon_px = preferred_icon_px.clamp(16, 256);
        let ids = self.shared.addresses().await;
        let total = ids.len();
        let mut ordered = vec![None; total];
        let mut set = JoinSet::new();

        for (idx, address) in ids.into_iter().enumerate() {
            // Drain one in-flight task once at the concurrency cap so slow/stalled tray
            // items cannot burst-spawn unbounded D-Bus queries.
            while set.len() >= MAX_CONCURRENT_SNAPSHOT_QUERIES {
                if let Some(Ok(Some((done_idx, snap)))) = set.join_next().await
                    && done_idx < ordered.len()
                {
                    ordered[done_idx] = Some(snap);
                }
            }
            let conn = self.conn.clone();
            set.spawn(async move {
                let client = SniItemClient::new(conn, address.bus_name, address.object_path).ok()?;
                let res = tokio::time::timeout(ITEM_SNAPSHOT_TIMEOUT, async {
                    let owner = client.pin_owner().await.ok()?;
                    // Never query an object exported by a replacement until that owner
                    // has a verified registration for this exact object path.
                    if address.unique_owner.as_deref() != Some(owner.bus_name()) {
                        return None;
                    }
                    let item = owner.snapshot_named(icon_px, client.bus_name()).await.ok()?;
                    // GetAll may have completed after the well-known name was transferred.
                    if client.bus_name() != owner.bus_name()
                        && client.pin_owner().await.ok()?.bus_name() != owner.bus_name()
                    {
                        return None;
                    }
                    Some(item)
                })
                .await
                .ok()??;
                Some((idx, res))
            });
        }

        while let Some(res) = set.join_next().await {
            if let Ok(Some((done_idx, snap))) = res
                && done_idx < ordered.len()
            {
                ordered[done_idx] = Some(snap);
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
