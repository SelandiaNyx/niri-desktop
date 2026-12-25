//! `org.kde.StatusNotifierWatcher` and `org.freedesktop.StatusNotifierWatcher` D-Bus
//! interface adapters and signal emitters.
//!
//! Forwards all registration state and limits to [`WatcherSharedState`].
//! Does NOT own D-Bus bus names, background tasks, or registry locking policy.

use std::sync::Arc;

use zbus::Connection;
use zbus::message::Header;
use zbus::object_server::SignalEmitter;

use super::super::SNI_WATCHER_OBJECT_PATH;
use super::registry::WatcherSharedState;

pub(super) struct KdeStatusNotifierWatcherObj {
    pub(super) shared: Arc<WatcherSharedState>,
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

pub(super) struct FdoStatusNotifierWatcherObj {
    pub(super) shared: Arc<WatcherSharedState>,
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

pub(super) async fn emit_watcher_item_registered(conn: &Connection, service: &str) {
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

pub(super) async fn emit_watcher_item_unregistered(conn: &Connection, service: &str) {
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

pub(super) async fn emit_watcher_host_registered(conn: &Connection) {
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
