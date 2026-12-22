//! Native Freedesktop & KDE StatusNotifier (`StatusNotifierWatcher`, `StatusNotifierHost`,
//! `StatusNotifierItem`) and Canonical `com.canonical.dbusmenu` engine built on `zbus 6.6`.

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::{RwLock, broadcast, watch};
use tokio::task::JoinSet;
use zbus::export::futures_core::Stream;
use zbus::message::Header;
use zbus::object_server::SignalEmitter;
use zbus::{Connection, OwnedVariant, Proxy, Structure, Variant};

pub const SNI_WATCHER_OBJECT_PATH: &str = "/StatusNotifierWatcher";
pub const SNI_WATCHER_KDE_BUS_NAME: &str = "org.kde.StatusNotifierWatcher";
pub const SNI_WATCHER_FDO_BUS_NAME: &str = "org.freedesktop.StatusNotifierWatcher";

pub const SNI_ITEM_KDE_INTERFACE: &str = "org.kde.StatusNotifierItem";
pub const SNI_ITEM_FDO_INTERFACE: &str = "org.freedesktop.StatusNotifierItem";
pub const SNI_DEFAULT_ITEM_OBJECT_PATH: &str = "/StatusNotifierItem";
pub const DBUSMENU_INTERFACE: &str = "com.canonical.dbusmenu";

const MAX_MENU_RECURSION_DEPTH: usize = 16;
const MAX_MENU_TOTAL_NODES: usize = 512;
const MAX_PIXMAP_DIMENSION: i32 = 512;
const MAX_PIXMAP_CANDIDATES: usize = 16;
const OWNER_PID_QUERY_TIMEOUT: Duration = Duration::from_millis(250);
const MAX_PROC_COMM_BYTES: u64 = 128;
const MAX_PROC_CMDLINE_BYTES: u64 = 4096;
const MAX_PROCESS_NAME_CHARS: usize = 64;

/// Requested `com.canonical.dbusmenu.GetLayout` property names.
pub const DBUSMENU_LAYOUT_PROPERTIES: &[&str] = &[
    "label",
    "enabled",
    "visible",
    "type",
    "toggle-type",
    "toggle-state",
    "children-display",
    "icon-name",
    "disposition",
];

#[derive(Debug, Error)]
pub enum SniError {
    #[error("SNI D-Bus error: {0}")]
    Zbus(#[from] zbus::Error),

    #[error("SNI standard D-Bus error: {0}")]
    Fdo(#[from] zbus::fdo::Error),

    #[error("invalid SNI item service address: {0}")]
    InvalidServiceAddress(String),

    #[error("malformed DBusMenu layout payload: {0}")]
    MalformedMenuLayout(String),
}

async fn next_stream_item<S: Stream + Unpin>(stream: &mut S) -> Option<S::Item> {
    std::future::poll_fn(|cx| Pin::new(&mut *stream).poll_next(cx)).await
}

// ============================================================================
// 1. Pixel Format Conversion (`IconPixmap` Network-Order ARGB32 -> RGBA8 / BGRA8)
// ============================================================================

/// Convert SNI `IconPixmap` network-byte-order `ARGB32` (`[A, R, G, B]` per pixel)
/// into straight-alpha `RGBA8` (`[R, G, B, A]`, suitable for `gdk4::MemoryFormat::R8g8b8a8`).
pub fn argb32_be_to_rgba8_straight(argb_be: &[u8]) -> Vec<u8> {
    let (pixels, _) = argb_be.as_chunks::<4>();
    let mut out = Vec::with_capacity(pixels.len() * 4);
    for &[a, r, g, b] in pixels {
        out.extend_from_slice(&[r, g, b, a]);
    }
    out
}

/// Convert SNI `IconPixmap` network-byte-order `ARGB32` (`[A, R, G, B]` per pixel)
/// into premultiplied little-endian Cairo `Format::ARgb32` (`[B_pre, G_pre, R_pre, A]` on x86_64).
pub fn argb32_be_to_cairo_bgra8_premultiplied(argb_be: &[u8]) -> Vec<u8> {
    let (pixels, _) = argb_be.as_chunks::<4>();
    let mut out = Vec::with_capacity(pixels.len() * 4);
    for &[a_u8, r_u8, g_u8, b_u8] in pixels {
        let a = u32::from(a_u8);
        let r = ((u32::from(r_u8) * a + 127) / 255) as u8;
        let g = ((u32::from(g_u8) * a + 127) / 255) as u8;
        let b = ((u32::from(b_u8) * a + 127) / 255) as u8;
        out.extend_from_slice(&[b, g, r, a_u8]);
    }
    out
}

/// Decoded SNI `IconPixmap` ready for GTK4 `MemoryTexture` (`rgba8`) or Cairo (`bgra8_premultiplied`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SniIconPixmap {
    pub width: u32,
    pub height: u32,
    /// Straight-alpha `R8G8B8A8` (`width * height * 4` bytes).
    pub rgba8: Vec<u8>,
    /// Premultiplied `B8G8R8A8` (`width * height * 4` bytes) for Cairo `Format::ARgb32`.
    pub cairo_bgra8_premultiplied: Vec<u8>,
}

impl SniIconPixmap {
    pub fn from_argb32_network_order(width: i32, height: i32, argb_be: &[u8]) -> Option<Self> {
        if width <= 0
            || height <= 0
            || width > MAX_PIXMAP_DIMENSION
            || height > MAX_PIXMAP_DIMENSION
        {
            return None;
        }
        let w = width as u32;
        let h = height as u32;
        let needed = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
        if argb_be.len() < needed {
            return None;
        }
        let slice = &argb_be[..needed];
        Some(Self {
            width: w,
            height: h,
            rgba8: argb32_be_to_rgba8_straight(slice),
            cairo_bgra8_premultiplied: argb32_be_to_cairo_bgra8_premultiplied(slice),
        })
    }
}

/// Select the sharpest SNI pixmap near `preferred_px` (defaulting to `24..=48` logical icon size).
pub fn select_best_sni_pixmap(
    candidates: &[(i32, i32, Vec<u8>)],
    preferred_px: u32,
) -> Option<SniIconPixmap> {
    let target = preferred_px.max(16) as i32;
    let mut best_ge: Option<(i32, SniIconPixmap)> = None;
    let mut best_lt: Option<(i32, SniIconPixmap)> = None;

    for (w, h, bytes) in candidates.iter().take(MAX_PIXMAP_CANDIDATES) {
        let Some(decoded) = SniIconPixmap::from_argb32_network_order(*w, *h, bytes) else {
            continue;
        };
        let dim = (*w).max(*h);
        if dim >= target {
            match &best_ge {
                Some((prev_dim, _)) if *prev_dim <= dim => {}
                _ => best_ge = Some((dim, decoded)),
            }
        } else {
            match &best_lt {
                Some((prev_dim, _)) if *prev_dim >= dim => {}
                _ => best_lt = Some((dim, decoded)),
            }
        }
    }

    best_ge.or(best_lt).map(|(_, pix)| pix)
}

// ============================================================================
// 2. SNI Service Registration Address Normalization
// ============================================================================

/// Parsed canonical SNI item address (`"<bus_name><object_path>"`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SniServiceAddress {
    /// Canonical string exposed in `RegisteredStatusNotifierItems` (e.g. `":1.84/StatusNotifierItem"`).
    pub registered_id: String,
    /// D-Bus destination bus name (`":1.84"` or `"org.kde.StatusNotifierItem-1234-1"`).
    pub bus_name: String,
    /// D-Bus object path (e.g. `"/StatusNotifierItem"` or `"/org/ayatana/NotificationItem/Fcitx"`).
    pub object_path: String,
    /// Resolved unique bus owner (`":1.84"`) used by `NameOwnerChanged` disconnect pruning.
    pub unique_owner: Option<String>,
}

/// Parse all three real-world `RegisterStatusNotifierItem(service)` argument conventions:
/// 1. Object-path only (`"/StatusNotifierItem"`, `"/org/ayatana/NotificationItem/app"`) + caller `sender` (`":1.42"`).
/// 2. Bus-name only (`":1.42"`, `"org.kde.StatusNotifierItem-999-1"`) -> defaults object path to `"/StatusNotifierItem"`.
/// 3. Combined `"<bus_name>/<object_path>"` (`":1.42/StatusNotifierItem"`).
pub fn parse_sni_service_registration(
    raw_service: &str,
    caller_sender: Option<&str>,
) -> Result<SniServiceAddress, SniError> {
    let trimmed = raw_service.trim();
    if trimmed.is_empty() {
        return Err(SniError::InvalidServiceAddress("empty service".into()));
    }

    let (bus_name, object_path) = if trimmed.starts_with('/') {
        let sender = caller_sender
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                SniError::InvalidServiceAddress(format!(
                    "object-path registration '{trimmed}' missing D-Bus sender header"
                ))
            })?;
        (sender.to_string(), trimmed.to_string())
    } else if let Some(slash_idx) = trimmed.find('/') {
        let bus = trimmed[..slash_idx].trim();
        let path = trimmed[slash_idx..].trim();
        if bus.is_empty() || !path.starts_with('/') {
            return Err(SniError::InvalidServiceAddress(trimmed.to_string()));
        }
        (bus.to_string(), path.to_string())
    } else {
        (
            trimmed.to_string(),
            SNI_DEFAULT_ITEM_OBJECT_PATH.to_string(),
        )
    };

    if zbus::ObjectPath::try_from(object_path.as_str()).is_err() {
        return Err(SniError::InvalidServiceAddress(format!(
            "invalid object path '{object_path}'"
        )));
    }

    let unique_owner = if bus_name.starts_with(':') {
        Some(bus_name.clone())
    } else {
        caller_sender
            .map(str::trim)
            .filter(|s| s.starts_with(':'))
            .map(ToOwned::to_owned)
    };

    let registered_id = format!("{bus_name}{object_path}");
    Ok(SniServiceAddress {
        registered_id,
        bus_name,
        object_path,
        unique_owner,
    })
}

/// Split an entry from `RegisteredStatusNotifierItems` into `(bus_name, object_path)`.
pub fn split_registered_sni_id(registered_id: &str) -> Result<(String, String), SniError> {
    let addr = parse_sni_service_registration(registered_id, None)?;
    Ok((addr.bus_name, addr.object_path))
}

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

// ============================================================================
// 4. `SniItemClient` (`org.kde.StatusNotifierItem` / `org.freedesktop.StatusNotifierItem`)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SniItemStatus {
    Passive,
    Active,
    NeedsAttention,
}

impl SniItemStatus {
    pub fn from_dbus(s: &str) -> Self {
        match s.trim() {
            "Passive" | "passive" => Self::Passive,
            "NeedsAttention" | "needsattention" | "NeedsAttentionStatus" => Self::NeedsAttention,
            _ => Self::Active,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SniItemCategory {
    ApplicationStatus,
    Communications,
    SystemServices,
    Hardware,
    Other(String),
}

impl SniItemCategory {
    pub fn from_dbus(s: &str) -> Self {
        match s.trim() {
            "" | "ApplicationStatus" => Self::ApplicationStatus,
            "Communications" => Self::Communications,
            "SystemServices" => Self::SystemServices,
            "Hardware" => Self::Hardware,
            other => Self::Other(other.to_string()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SniScrollOrientation {
    Vertical,
    Horizontal,
}

impl SniScrollOrientation {
    pub const fn as_dbus_str(self) -> &'static str {
        match self {
            Self::Vertical => "vertical",
            Self::Horizontal => "horizontal",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SniToolTip {
    pub icon_name: String,
    pub title: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SniItemSnapshot {
    pub registered_id: String,
    pub bus_name: String,
    pub object_path: String,
    pub interface_name: String,
    pub id: String,
    pub title: String,
    pub status: SniItemStatus,
    pub category: SniItemCategory,
    pub icon_name: String,
    pub icon_theme_path: Option<String>,
    pub icon_pixmap: Option<SniIconPixmap>,
    #[serde(default)]
    pub label: Option<String>,
    pub overlay_icon_name: Option<String>,
    pub attention_icon_name: Option<String>,
    pub tooltip: Option<SniToolTip>,
    pub item_is_menu: bool,
    pub menu_path: Option<String>,
    /// Unix PID owning the D-Bus connection (`GetConnectionUnixProcessID`), when resolvable.
    #[serde(default)]
    pub owner_pid: Option<u32>,
    /// Best-effort human-meaningful process name resolved from `/proc/<pid>` (`comm`/`cmdline`/`exe`).
    #[serde(default)]
    pub process_name: Option<String>,
}

impl SniItemSnapshot {
    /// Best human-readable tooltip text combining `tooltip.title`, `tooltip.description`, or `title`.
    pub fn effective_tooltip_text(&self) -> String {
        if let Some(ref tt) = self.tooltip {
            let t = tt.title.trim();
            let d = strip_simple_html_tags(tt.description.trim());
            if !t.is_empty() && !d.is_empty() && d != t {
                return format!("{t}\n{d}");
            }
            if !t.is_empty() {
                return t.to_string();
            }
            if !d.is_empty() {
                return d;
            }
        }
        if !self.title.trim().is_empty() {
            return self.title.trim().to_string();
        }
        self.id.clone()
    }
}

fn strip_simple_html_tags(input: &str) -> String {
    if !input.contains('<') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    for ch in input.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.trim().to_string()
}

/// Return `true` when a process name is a generic runtime/launcher wrapper rather than an app name.
fn is_generic_process_name(name: &str) -> bool {
    let low = name.trim().to_ascii_lowercase();
    if low.is_empty() {
        return true;
    }
    if matches!(
        low.as_str(),
        "mainthread"
            | "wine64-preloader"
            | "wine-preloader"
            | "wine"
            | "wine64"
            | "node"
            | "nodejs"
            | "java"
            | "javaw"
            | "sh"
            | "bash"
            | "dash"
            | "zsh"
            | "env"
            | "app.asar"
            | "index.js"
            | "main.js"
    ) {
        return true;
    }
    for prefix in ["python", "electron"] {
        if let Some(rest) = low.strip_prefix(prefix)
            && (rest.is_empty() || rest.chars().all(|c| c.is_ascii_digit() || c == '.'))
        {
            return true;
        }
    }
    low.starts_with("ld-linux")
}

/// Extract a clean basename from a POSIX (`/`) or Windows/Wine (`\`) path token.
fn cross_platform_basename(raw: &str) -> &str {
    raw.rsplit(['/', '\\'])
        .find(|seg| !seg.is_empty())
        .unwrap_or(raw)
}

/// Strip control characters / newlines and clamp process names to a safe display length.
fn sanitize_process_name(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_PROCESS_NAME_CHARS)
        .collect();
    let trimmed = cleaned.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn read_bounded_bytes(path: &Path, max_bytes: u64) -> Option<Vec<u8>> {
    let file = std::fs::File::open(path).ok()?;
    let mut buf = Vec::new();
    file.take(max_bytes).read_to_end(&mut buf).ok()?;
    Some(buf)
}

fn extract_name_from_cmdline_bytes(bytes: &[u8]) -> Option<String> {
    let args: Vec<String> = bytes
        .split(|&b| b == 0)
        .filter(|slice| !slice.is_empty())
        .map(|slice| String::from_utf8_lossy(slice).into_owned())
        .collect();
    if args.is_empty() {
        return None;
    }

    let mut skip_next = false;
    for (idx, arg) in args.iter().enumerate() {
        if skip_next {
            skip_next = false;
            // Flag argument for `-m <module>` or `-jar <file.jar>` is often the real app identity.
            let base = cross_platform_basename(arg);
            if let Some(clean) = sanitize_process_name(base)
                && !is_generic_process_name(&clean)
            {
                return Some(clean);
            }
            continue;
        }
        let trimmed = arg.trim();
        if trimmed.is_empty() {
            continue;
        }
        if idx > 0 && trimmed.starts_with('-') {
            if matches!(trimmed, "-m" | "-jar" | "-c") {
                skip_next = trimmed != "-c";
            }
            continue;
        }

        let base = cross_platform_basename(trimmed);
        let base_low = base.to_ascii_lowercase();
        // Electron packages often pass `/usr/lib/<app>/app.asar` — use `<app>` parent directory.
        if base_low == "app.asar"
            && let Some(parent) = trimmed
                .rsplit(['/', '\\'])
                .nth(1)
                .filter(|p| !p.is_empty())
        {
            let p_low = parent.to_ascii_lowercase();
            if !matches!(
                p_low.as_str(),
                "lib" | "lib64" | "usr" | "opt" | "bin" | "share" | "resources" | "app"
            ) && let Some(clean) = sanitize_process_name(parent)
                && !is_generic_process_name(&clean)
            {
                return Some(clean);
            }
        }

        if let Some(clean) = sanitize_process_name(base)
            && !is_generic_process_name(&clean)
        {
            return Some(clean);
        }
    }
    None
}

/// Resolve the most informative process name for `pid` from `<proc_root>/<pid>/{comm,cmdline,exe}`.
///
/// Pure and parameterized on `proc_root` for deterministic unit testing without touching host `/proc`.
/// When `comm` is generic (`python3`, `electron`, `node`, `java`, `MainThread`, `wine64-preloader`,
/// etc.), falls back to `/proc/<pid>/cmdline` script/binary basename and then `/proc/<pid>/exe` stem.
pub fn resolve_process_name_from_proc_in(proc_root: &Path, pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    let pid_dir = proc_root.join(pid.to_string());
    let comm = read_bounded_bytes(&pid_dir.join("comm"), MAX_PROC_COMM_BYTES)
        .and_then(|b| sanitize_process_name(&String::from_utf8_lossy(&b)));

    if let Some(ref c) = comm
        && !is_generic_process_name(c)
    {
        // Linux truncates `/proc/<pid>/comm` at 15 bytes (`TASK_COMM_LEN - 1`).
        // Prefer the full `exe` filename if it is simply the untruncated version of `comm`.
        if c.len() == 15
            && let Ok(exe_path) = std::fs::read_link(pid_dir.join("exe"))
            && let Some(exe_name) = exe_path
                .file_name()
                .and_then(|s| s.to_str())
                .and_then(sanitize_process_name)
            && !is_generic_process_name(&exe_name)
            && exe_name.to_ascii_lowercase().starts_with(&c.to_ascii_lowercase())
        {
            return Some(exe_name);
        }
        return Some(c.clone());
    }

    if let Some(from_cmd) = read_bounded_bytes(&pid_dir.join("cmdline"), MAX_PROC_CMDLINE_BYTES)
        .and_then(|b| extract_name_from_cmdline_bytes(&b))
    {
        return Some(from_cmd);
    }

    if let Ok(exe_path) = std::fs::read_link(pid_dir.join("exe")) {
        let stem = exe_path
            .file_stem()
            .or_else(|| exe_path.file_name())
            .and_then(|s| s.to_str())
            .and_then(sanitize_process_name);
        if let Some(s) = stem
            && !is_generic_process_name(&s)
        {
            return Some(s);
        }
    }

    comm
}

/// Async client for inspecting and invoking actions on a single `StatusNotifierItem`.
#[derive(Clone)]
pub struct SniItemClient {
    conn: Connection,
    registered_id: String,
    bus_name: String,
    object_path: String,
}

impl SniItemClient {
    pub fn new(
        conn: Connection,
        bus_name: impl Into<String>,
        object_path: impl Into<String>,
    ) -> Result<Self, SniError> {
        let bus_name = bus_name.into();
        let object_path = object_path.into();
        if bus_name.trim().is_empty() || zbus::ObjectPath::try_from(object_path.as_str()).is_err() {
            return Err(SniError::InvalidServiceAddress(format!(
                "{bus_name}{object_path}"
            )));
        }
        let registered_id = format!("{bus_name}{object_path}");
        Ok(Self {
            conn,
            registered_id,
            bus_name,
            object_path,
        })
    }

    pub fn from_registered_id(conn: Connection, registered_id: &str) -> Result<Self, SniError> {
        let (bus_name, object_path) = split_registered_sni_id(registered_id)?;
        Self::new(conn, bus_name, object_path)
    }

    pub fn bus_name(&self) -> &str {
        &self.bus_name
    }

    pub fn object_path(&self) -> &str {
        &self.object_path
    }

    async fn detect_interface_and_props(
        &self,
    ) -> Result<(String, HashMap<String, OwnedVariant>), SniError> {
        let props_proxy = Proxy::new(
            &self.conn,
            self.bus_name.as_str(),
            self.object_path.as_str(),
            "org.freedesktop.DBus.Properties",
        )
        .await?;

        for iface in [SNI_ITEM_KDE_INTERFACE, SNI_ITEM_FDO_INTERFACE] {
            if let Ok(map) = props_proxy
                .call::<_, _, HashMap<String, OwnedVariant>>("GetAll", &(iface,))
                .await
                && !map.is_empty()
            {
                return Ok((iface.to_string(), map));
            }
        }

        // Concurrent per-property fallback for tray items whose D-Bus toolkit rejects `GetAll`.
        let fallback_target = std::sync::Arc::new((
            self.conn.clone(),
            self.bus_name.clone(),
            self.object_path.clone(),
        ));
        for iface in [SNI_ITEM_KDE_INTERFACE, SNI_ITEM_FDO_INTERFACE] {
            let mut set = JoinSet::new();
            for &key in &[
                "Id",
                "Title",
                "Status",
                "Category",
                "IconName",
                "IconThemePath",
                "IconPixmap",
                "XAyatanaLabel",
                "OverlayIconName",
                "AttentionIconName",
                "ToolTip",
                "ItemIsMenu",
                "Menu",
            ] {
                let target = fallback_target.clone();
                set.spawn(async move {
                    let proxy = Proxy::new(
                        &target.0,
                        target.1.as_str(),
                        target.2.as_str(),
                        "org.freedesktop.DBus.Properties",
                    )
                    .await
                    .ok()?;
                    let val = tokio::time::timeout(
                        Duration::from_millis(400),
                        proxy.call::<_, _, OwnedVariant>("Get", &(iface, key)),
                    )
                    .await
                    .ok()?
                    .ok()?;
                    Some((key, val))
                });
            }
            let mut map = HashMap::new();
            while let Some(res) = set.join_next().await {
                if let Ok(Some((key, val))) = res {
                    map.insert(key.to_string(), val);
                }
            }
            if !map.is_empty() {
                return Ok((iface.to_string(), map));
            }
        }

        Err(SniError::Fdo(zbus::fdo::Error::UnknownInterface(format!(
            "no StatusNotifierItem interface on {}",
            self.registered_id
        ))))
    }

    async fn resolve_owner_pid(&self) -> Option<u32> {
        tokio::time::timeout(OWNER_PID_QUERY_TIMEOUT, async {
            let dbus_proxy = Proxy::new(
                &self.conn,
                "org.freedesktop.DBus",
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
            )
            .await
            .ok()?;
            let pid: u32 = dbus_proxy
                .call("GetConnectionUnixProcessID", &(self.bus_name.as_str(),))
                .await
                .ok()?;
            (pid > 0).then_some(pid)
        })
        .await
        .ok()
        .flatten()
    }

    /// Query all standard `StatusNotifierItem` properties and decode `IconPixmap` into RGBA8 + Cairo BGRA8.
    pub async fn query_snapshot(&self, preferred_icon_px: u32) -> Result<SniItemSnapshot, SniError> {
        let (interface_name, props) = self.detect_interface_and_props().await?;
        let owner_pid = self.resolve_owner_pid().await;
        let process_name =
            owner_pid.and_then(|pid| resolve_process_name_from_proc_in(Path::new("/proc"), pid));

        let id = props
            .get("Id")
            .and_then(owned_variant_to_string)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| self.bus_name.clone());
        let title = props
            .get("Title")
            .and_then(owned_variant_to_string)
            .unwrap_or_else(|| id.clone());
        let status = props
            .get("Status")
            .and_then(owned_variant_to_string)
            .map(|s| SniItemStatus::from_dbus(&s))
            .unwrap_or(SniItemStatus::Active);
        let category = props
            .get("Category")
            .and_then(owned_variant_to_string)
            .map(|s| SniItemCategory::from_dbus(&s))
            .unwrap_or(SniItemCategory::ApplicationStatus);
        let icon_name = props
            .get("IconName")
            .and_then(owned_variant_to_string)
            .unwrap_or_default();
        let icon_theme_path = props
            .get("IconThemePath")
            .and_then(owned_variant_to_string)
            .filter(|s| !s.trim().is_empty());
        let overlay_icon_name = props
            .get("OverlayIconName")
            .and_then(owned_variant_to_string)
            .filter(|s| !s.trim().is_empty());
        let attention_icon_name = props
            .get("AttentionIconName")
            .and_then(owned_variant_to_string)
            .filter(|s| !s.trim().is_empty());

        let icon_pixmap = props
            .get("IconPixmap")
            .and_then(extract_sni_pixmap_array)
            .and_then(|arr| select_best_sni_pixmap(&arr, preferred_icon_px));
        let label = props
            .get("XAyatanaLabel")
            .and_then(owned_variant_to_string)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let tooltip = props.get("ToolTip").and_then(extract_sni_tooltip);
        let item_is_menu = props
            .get("ItemIsMenu")
            .and_then(owned_variant_to_bool)
            .unwrap_or(false);
        let menu_path = props
            .get("Menu")
            .and_then(owned_variant_to_string)
            .filter(|p| !p.is_empty() && p != "/");

        Ok(SniItemSnapshot {
            registered_id: self.registered_id.clone(),
            bus_name: self.bus_name.clone(),
            object_path: self.object_path.clone(),
            interface_name,
            id,
            title,
            status,
            category,
            icon_name,
            icon_theme_path,
            icon_pixmap,
            label,
            overlay_icon_name,
            attention_icon_name,
            tooltip,
            item_is_menu,
            menu_path,
            owner_pid,
            process_name,
        })
    }

    async fn call_item_method<B: serde::Serialize + zbus::zvariant::DynamicType>(
        &self,
        method: &str,
        body: &B,
    ) -> Result<(), SniError> {
        let kde_proxy = Proxy::new(
            &self.conn,
            self.bus_name.as_str(),
            self.object_path.as_str(),
            SNI_ITEM_KDE_INTERFACE,
        )
        .await?;
        match kde_proxy.call::<_, _, ()>(method, body).await {
            Ok(()) => Ok(()),
            Err(zbus::Error::MethodError(ref name, _, _))
                if name.as_str().contains("UnknownInterface")
                    || name.as_str().contains("UnknownMethod") =>
            {
                let fdo_proxy = Proxy::new(
                    &self.conn,
                    self.bus_name.as_str(),
                    self.object_path.as_str(),
                    SNI_ITEM_FDO_INTERFACE,
                )
                .await?;
                fdo_proxy.call::<_, _, ()>(method, body).await?;
                Ok(())
            }
            Err(err) => Err(SniError::Zbus(err)),
        }
    }

    /// Primary left-click activation (`Activate(x, y)`).
    pub async fn activate(&self, x: i32, y: i32) -> Result<(), SniError> {
        self.call_item_method("Activate", &(x, y)).await
    }

    /// Middle-click activation (`SecondaryActivate(x, y)`).
    pub async fn secondary_activate(&self, x: i32, y: i32) -> Result<(), SniError> {
        self.call_item_method("SecondaryActivate", &(x, y)).await
    }

    /// Right-click fallback menu request (`ContextMenu(x, y)`) when the app provides no `Menu` object path.
    pub async fn context_menu(&self, x: i32, y: i32) -> Result<(), SniError> {
        self.call_item_method("ContextMenu", &(x, y)).await
    }

    /// Scroll wheel interaction (`Scroll(delta, orientation)`).
    pub async fn scroll(
        &self,
        delta: i32,
        orientation: SniScrollOrientation,
    ) -> Result<(), SniError> {
        self.call_item_method("Scroll", &(delta, orientation.as_dbus_str()))
            .await
    }

    /// Construct a `DbusMenuClient` when this item exposes a valid `Menu` object path.
    pub fn menu_client(&self, menu_object_path: &str) -> Result<DbusMenuClient, SniError> {
        DbusMenuClient::new(self.conn.clone(), self.bus_name.clone(), menu_object_path)
    }
}

// ============================================================================
// 5. `com.canonical.dbusmenu` Recursive Layout Parser & Event Client
// ============================================================================

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrayMenuToggleType {
    #[default]
    None,
    Checkmark,
    Radio,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrayMenuNode {
    pub id: i32,
    /// Raw DBusMenu label (may contain `_` mnemonic markers).
    pub raw_label: String,
    /// Display label with single `_` mnemonics stripped (`"__"` -> `"_"`).
    pub label: String,
    pub enabled: bool,
    pub visible: bool,
    pub is_separator: bool,
    pub toggle_type: TrayMenuToggleType,
    /// `Some(true)` when checked, `Some(false)` when unchecked, `None` when indeterminate / not toggleable.
    pub toggle_state: Option<bool>,
    pub has_submenu: bool,
    pub icon_name: Option<String>,
    pub disposition: Option<String>,
    pub children: Vec<TrayMenuNode>,
}

/// Strip DBusMenu / GTK single-underscore mnemonic markers while collapsing `"__"` to `"_"`.
pub fn strip_dbusmenu_mnemonic(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '_' {
            if chars.peek() == Some(&'_') {
                let _ = chars.next();
                out.push('_');
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// Recursively parse a `com.canonical.dbusmenu.GetLayout` `(ia{sv}av)` `Variant` or `OwnedVariant`
/// into a strongly typed `TrayMenuNode` tree.
pub fn parse_dbusmenu_layout_variant(val: &Variant<'_>) -> Result<TrayMenuNode, SniError> {
    let mut remaining_nodes = MAX_MENU_TOTAL_NODES;
    parse_dbusmenu_node_inner(val, 0, &mut remaining_nodes).ok_or_else(|| {
        SniError::MalformedMenuLayout("expected (ia{sv}av) DBusMenu structure".into())
    })
}

pub fn parse_dbusmenu_layout_owned(val: &OwnedVariant) -> Result<TrayMenuNode, SniError> {
    parse_dbusmenu_layout_variant(val)
}

fn unwrap_variant<'a>(mut v: &'a Variant<'a>) -> &'a Variant<'a> {
    for _ in 0..8 {
        match v {
            Variant::Variant(inner) => v = inner.as_ref(),
            _ => break,
        }
    }
    v
}

fn parse_dbusmenu_node_inner(
    raw: &Variant<'_>,
    depth: usize,
    remaining_nodes: &mut usize,
) -> Option<TrayMenuNode> {
    if depth > MAX_MENU_RECURSION_DEPTH || *remaining_nodes == 0 {
        return None;
    }
    let unwrapped = unwrap_variant(raw);
    let Variant::Structure(structure) = unwrapped else {
        return None;
    };
    parse_dbusmenu_structure_bounded(structure, depth, remaining_nodes)
}

pub fn parse_dbusmenu_structure(structure: &Structure<'_>, depth: usize) -> Option<TrayMenuNode> {
    let mut remaining_nodes = MAX_MENU_TOTAL_NODES;
    parse_dbusmenu_structure_bounded(structure, depth, &mut remaining_nodes)
}

fn parse_dbusmenu_structure_bounded(
    structure: &Structure<'_>,
    depth: usize,
    remaining_nodes: &mut usize,
) -> Option<TrayMenuNode> {
    if depth > MAX_MENU_RECURSION_DEPTH || *remaining_nodes == 0 {
        return None;
    }
    let fields = structure.fields();
    if fields.len() != 3 {
        return None;
    }

    let id = variant_to_i32(&fields[0])?;
    *remaining_nodes -= 1;
    let props = extract_string_variant_map(&fields[1]);

    let mut children = Vec::new();
    let child_field = unwrap_variant(&fields[2]);
    if let Variant::Array(arr) = child_field {
        for elem in arr.inner() {
            if *remaining_nodes == 0 {
                break;
            }
            if let Some(child_node) = parse_dbusmenu_node_inner(elem, depth + 1, remaining_nodes) {
                children.push(child_node);
            }
        }
    }

    Some(build_tray_menu_node_from_props(id, &props, children))
}

fn parse_dbusmenu_top_tuple(
    id: i32,
    raw_props: &HashMap<String, OwnedVariant>,
    raw_children: &[OwnedVariant],
) -> TrayMenuNode {
    let mut props: HashMap<String, &Variant<'_>> = HashMap::with_capacity(raw_props.len());
    for (k, v) in raw_props {
        props.insert(k.clone(), unwrap_variant(v));
    }
    let mut remaining_nodes = MAX_MENU_TOTAL_NODES.saturating_sub(1);
    let mut children = Vec::new();
    for elem in raw_children {
        if remaining_nodes == 0 {
            break;
        }
        if let Some(child_node) = parse_dbusmenu_node_inner(elem, 1, &mut remaining_nodes) {
            children.push(child_node);
        }
    }
    build_tray_menu_node_from_props(id, &props, children)
}

fn build_tray_menu_node_from_props(
    id: i32,
    props: &HashMap<String, &Variant<'_>>,
    children: Vec<TrayMenuNode>,
) -> TrayMenuNode {
    let raw_label = props
        .get("label")
        .and_then(|v| variant_to_string(v))
        .unwrap_or_default();
    let label = strip_dbusmenu_mnemonic(&raw_label);
    let enabled = props
        .get("enabled")
        .and_then(|v| variant_to_bool(v))
        .unwrap_or(true);
    let visible = props
        .get("visible")
        .and_then(|v| variant_to_bool(v))
        .unwrap_or(true);
    let item_type = props
        .get("type")
        .and_then(|v| variant_to_string(v))
        .unwrap_or_else(|| "standard".to_string());
    let is_separator = item_type == "separator";

    let toggle_type = match props
        .get("toggle-type")
        .and_then(|v| variant_to_string(v))
        .as_deref()
    {
        Some("checkmark") => TrayMenuToggleType::Checkmark,
        Some("radio") => TrayMenuToggleType::Radio,
        _ => TrayMenuToggleType::None,
    };

    let toggle_state = match props.get("toggle-state").and_then(|v| variant_to_i32(v)) {
        Some(1) => Some(true),
        Some(0) => Some(false),
        _ => None,
    };

    let children_display = props
        .get("children-display")
        .and_then(|v| variant_to_string(v))
        .unwrap_or_default();
    let icon_name = props
        .get("icon-name")
        .and_then(|v| variant_to_string(v))
        .filter(|s| !s.trim().is_empty());
    let disposition = props
        .get("disposition")
        .and_then(|v| variant_to_string(v))
        .filter(|s| !s.trim().is_empty());

    let has_submenu = children_display == "submenu" || !children.is_empty();

    TrayMenuNode {
        id,
        raw_label,
        label,
        enabled,
        visible,
        is_separator,
        toggle_type,
        toggle_state,
        has_submenu,
        icon_name,
        disposition,
        children,
    }
}

/// Async client for `com.canonical.dbusmenu` context menus exported by SNI tray items.
#[derive(Clone)]
pub struct DbusMenuClient {
    conn: Connection,
    bus_name: String,
    menu_path: String,
}

impl DbusMenuClient {
    pub fn new(
        conn: Connection,
        bus_name: impl Into<String>,
        menu_path: impl Into<String>,
    ) -> Result<Self, SniError> {
        let bus_name = bus_name.into();
        let menu_path = menu_path.into();
        if bus_name.trim().is_empty() || zbus::ObjectPath::try_from(menu_path.as_str()).is_err() {
            return Err(SniError::InvalidServiceAddress(format!(
                "{bus_name}{menu_path}"
            )));
        }
        Ok(Self {
            conn,
            bus_name,
            menu_path,
        })
    }

    async fn proxy(&self) -> Result<Proxy<'_>, SniError> {
        Ok(Proxy::new(
            &self.conn,
            self.bus_name.as_str(),
            self.menu_path.as_str(),
            DBUSMENU_INTERFACE,
        )
        .await?)
    }

    /// Notify the application that submenu `id` (`0` for root) is about to open (`AboutToShow(id)`).
    pub async fn about_to_show(&self, id: i32) -> Result<bool, SniError> {
        let proxy = self.proxy().await?;
        match proxy.call::<_, _, bool>("AboutToShow", &(id,)).await {
            Ok(need_update) => Ok(need_update),
            // Some minimal DBusMenu servers omit `AboutToShow`; treat as non-fatal `false`.
            Err(zbus::Error::MethodError(ref name, _, _))
                if name.as_str().contains("UnknownMethod") =>
            {
                Ok(false)
            }
            Err(err) => Err(SniError::Zbus(err)),
        }
    }

    /// Fetch the menu tree `(revision, root_node)` via
    /// `GetLayout(parent_id, recursion_depth, DBUSMENU_LAYOUT_PROPERTIES)`.
    pub async fn get_layout(
        &self,
        parent_id: i32,
        recursion_depth: i32,
    ) -> Result<(u32, TrayMenuNode), SniError> {
        let proxy = self.proxy().await?;
        let msg = proxy
            .call_method(
                "GetLayout",
                &(parent_id, recursion_depth, DBUSMENU_LAYOUT_PROPERTIES),
            )
            .await?;

        // Standard Canonical DBusMenu return signature: `u(ia{sv}av)`
        if let Ok((revision, (root_id, root_props, root_children))) = msg
            .body()
            .deserialize::<(u32, (i32, HashMap<String, OwnedVariant>, Vec<OwnedVariant>))>()
        {
            let root = parse_dbusmenu_top_tuple(root_id, &root_props, &root_children);
            return Ok((revision, root));
        }

        // Fallback if an implementation wraps the root tuple in a Variant `uv`
        let (revision, raw_variant): (u32, OwnedVariant) = msg.body().deserialize()?;
        let root = parse_dbusmenu_layout_owned(&raw_variant)?;
        Ok((revision, root))
    }

    /// Prepare and fetch the full menu tree (`AboutToShow(0)` followed by `GetLayout(0, -1, ...)`).
    pub async fn fetch_full_menu(&self) -> Result<(u32, TrayMenuNode), SniError> {
        let _ = self.about_to_show(0).await;
        self.get_layout(0, -1).await
    }

    /// Dispatch a DBusMenu interaction event (`"clicked"`, `"opened"`, `"closed"`, `"hovered"`).
    pub async fn send_event(
        &self,
        id: i32,
        event_id: &str,
        timestamp: Option<u32>,
    ) -> Result<(), SniError> {
        let proxy = self.proxy().await?;
        let ts = timestamp.unwrap_or_else(|| {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs() as u32)
                .unwrap_or(0)
        });
        let data = Variant::I32(0);
        proxy
            .call::<_, _, ()>("Event", &(id, event_id, data, ts))
            .await?;
        Ok(())
    }

    /// Convenience helper invoking `Event(id, "clicked", 0, now)`.
    pub async fn click_item(&self, id: i32) -> Result<(), SniError> {
        self.send_event(id, "clicked", None).await
    }
}

// ============================================================================
// Variant Extraction Helpers (`zbus 6.6` `Variant` / `OwnedVariant`)
// ============================================================================

fn owned_variant_to_string(v: &OwnedVariant) -> Option<String> {
    variant_to_string(v)
}

fn owned_variant_to_bool(v: &OwnedVariant) -> Option<bool> {
    variant_to_bool(v)
}

fn variant_to_string(v: &Variant<'_>) -> Option<String> {
    match unwrap_variant(v) {
        Variant::Str(s) => Some(s.as_str().to_string()),
        Variant::ObjectPath(p) => Some(p.as_str().to_string()),
        Variant::Signature(sig) => Some(sig.to_string()),
        _ => None,
    }
}

fn variant_to_bool(v: &Variant<'_>) -> Option<bool> {
    match unwrap_variant(v) {
        Variant::Bool(b) => Some(*b),
        Variant::U8(n) => Some(*n != 0),
        Variant::I32(n) => Some(*n != 0),
        _ => None,
    }
}

fn variant_to_i32(v: &Variant<'_>) -> Option<i32> {
    match unwrap_variant(v) {
        Variant::I32(n) => Some(*n),
        Variant::U32(n) => i32::try_from(*n).ok(),
        Variant::I16(n) => Some(i32::from(*n)),
        Variant::U16(n) => Some(i32::from(*n)),
        Variant::U8(n) => Some(i32::from(*n)),
        Variant::I64(n) => i32::try_from(*n).ok(),
        _ => None,
    }
}

fn extract_string_variant_map<'a>(v: &'a Variant<'a>) -> HashMap<String, &'a Variant<'a>> {
    let mut out = HashMap::new();
    if let Variant::Dict(dict) = unwrap_variant(v) {
        for (k, val) in dict.iter() {
            if let Some(key_str) = variant_to_string(k) {
                out.insert(key_str, unwrap_variant(val));
            }
        }
    }
    out
}

fn extract_sni_pixmap_array(v: &OwnedVariant) -> Option<Vec<(i32, i32, Vec<u8>)>> {
    if let Ok(typed) = Vec::<(i32, i32, Vec<u8>)>::try_from(v.clone()) {
        return Some(typed);
    }
    let Variant::Array(arr) = unwrap_variant(v) else {
        return None;
    };
    let mut out = Vec::new();
    for item in arr.inner() {
        let Variant::Structure(st) = unwrap_variant(item) else {
            continue;
        };
        let fields = st.fields();
        if fields.len() != 3 {
            continue;
        }
        let Some(w) = variant_to_i32(&fields[0]) else {
            continue;
        };
        let Some(h) = variant_to_i32(&fields[1]) else {
            continue;
        };
        if let Variant::Array(byte_arr) = unwrap_variant(&fields[2]) {
            let mut bytes = Vec::with_capacity(byte_arr.len());
            let mut ok = true;
            for b in byte_arr.inner() {
                if let Variant::U8(u) = b {
                    bytes.push(*u);
                } else {
                    ok = false;
                    break;
                }
            }
            if ok {
                out.push((w, h, bytes));
            }
        }
    }
    Some(out)
}

fn extract_sni_tooltip(v: &OwnedVariant) -> Option<SniToolTip> {
    // Standard SNI ToolTip signature: `(sa(iiay)ss)`
    if let Variant::Structure(st) = unwrap_variant(v) {
        let fields = st.fields();
        if fields.len() == 4 {
            let icon_name = variant_to_string(&fields[0]).unwrap_or_default();
            let title = variant_to_string(&fields[2]).unwrap_or_default();
            let description = variant_to_string(&fields[3]).unwrap_or_default();
            if !title.is_empty() || !description.is_empty() || !icon_name.is_empty() {
                return Some(SniToolTip {
                    icon_name,
                    title,
                    description,
                });
            }
        }
    }
    // Non-standard plain string fallback
    if let Some(text) = variant_to_string(v)
        && !text.trim().is_empty()
    {
        return Some(SniToolTip {
            icon_name: String::new(),
            title: text.trim().to_string(),
            description: String::new(),
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use std::process::Stdio;
    use std::sync::atomic::{AtomicI32, Ordering};
    use std::time::Duration;

    use tokio::io::{AsyncBufReadExt, BufReader};
    use tokio::process::Command;
    use zbus::{Array, Dict, Signature};

    use super::*;

    #[test]
    fn converts_argb32_network_order_to_rgba8_and_premultiplied_cairo_bgra8() {
        // 2 pixels in network byte order ARGB32:
        // Pixel 0: A=128 (~50.2%), R=200, G=100, B=50
        // Pixel 1: A=255 (opaque), R=57 (0x39), G=197 (0xC5), B=187 (0xBB)
        let argb_be = vec![128, 200, 100, 50, 255, 57, 197, 187];

        let pix = SniIconPixmap::from_argb32_network_order(2, 1, &argb_be).expect("valid 2x1");
        assert_eq!(pix.width, 2);
        assert_eq!(pix.height, 1);

        // Straight RGBA8: [R, G, B, A]
        assert_eq!(pix.rgba8, vec![200, 100, 50, 128, 57, 197, 187, 255]);

        // Premultiplied Cairo BGRA8: [B*a/255, G*a/255, R*a/255, A]
        // 50*128 = 6400 -> (6400+127)/255 = 25
        // 100*128 = 12800 -> (12800+127)/255 = 50
        // 200*128 = 25600 -> (25600+127)/255 = 100
        assert_eq!(
            pix.cairo_bgra8_premultiplied,
            vec![25, 50, 100, 128, 187, 197, 57, 255]
        );

        // Reject malformed / truncated / negative dimensions safely
        assert!(SniIconPixmap::from_argb32_network_order(-1, 16, &argb_be).is_none());
        assert!(SniIconPixmap::from_argb32_network_order(16, 16, &argb_be).is_none());
    }

    #[test]
    fn parses_all_three_sni_service_registration_conventions() {
        // 1. libappindicator / Electron object-path style
        let a1 = parse_sni_service_registration(
            "/org/ayatana/NotificationItem/Fcitx",
            Some(":1.77"),
        )
        .unwrap();
        assert_eq!(a1.bus_name, ":1.77");
        assert_eq!(a1.object_path, "/org/ayatana/NotificationItem/Fcitx");
        assert_eq!(a1.registered_id, ":1.77/org/ayatana/NotificationItem/Fcitx");
        assert_eq!(a1.unique_owner.as_deref(), Some(":1.77"));

        // 2. Classic KDE well-known bus name style
        let a2 = parse_sni_service_registration(
            "org.kde.StatusNotifierItem-4321-1",
            Some(":1.88"),
        )
        .unwrap();
        assert_eq!(a2.bus_name, "org.kde.StatusNotifierItem-4321-1");
        assert_eq!(a2.object_path, "/StatusNotifierItem");
        assert_eq!(
            a2.registered_id,
            "org.kde.StatusNotifierItem-4321-1/StatusNotifierItem"
        );
        assert_eq!(a2.unique_owner.as_deref(), Some(":1.88"));

        // 3. Combined `<bus_name>/<object_path>`
        let a3 = parse_sni_service_registration(":1.99/CustomItem", None).unwrap();
        assert_eq!(a3.bus_name, ":1.99");
        assert_eq!(a3.object_path, "/CustomItem");
    }

    #[test]
    fn parses_recursive_dbusmenu_layout_tree_and_mnemonics() {
        assert_eq!(strip_dbusmenu_mnemonic("_Open File__Name"), "Open File_Name");

        // Build nested `(ia{sv}av)` tree using `zbus 6.6` native `Structure`, `Dict`, `Array`
        let make_node = |id: i32,
                         props: Vec<(&str, Variant<'static>)>,
                         children: Vec<Variant<'static>>|
         -> Variant<'static> {
            let mut dict = Dict::new(&Signature::Str, &Signature::Variant);
            for (k, v) in props {
                dict.append(Variant::from(k.to_string()), Variant::Variant(Box::new(v)))
                    .unwrap();
            }
            let mut arr = Array::new(&Signature::Variant);
            for child in children {
                arr.append(Variant::Variant(Box::new(child))).unwrap();
            }
            let st = Structure::builder()
                .add_field(id)
                .append_field(Variant::Dict(dict))
                .append_field(Variant::Array(arr))
                .build()
                .unwrap();
            Variant::Structure(st)
        };

        let sub_child = make_node(
            21,
            vec![
                ("label", Variant::from("_Chinese Pinyin".to_string())),
                ("toggle-type", Variant::from("radio".to_string())),
                ("toggle-state", Variant::I32(1)),
            ],
            vec![],
        );
        let submenu = make_node(
            2,
            vec![
                ("label", Variant::from("_Input Method".to_string())),
                ("children-display", Variant::from("submenu".to_string())),
            ],
            vec![sub_child],
        );
        let sep = make_node(
            3,
            vec![("type", Variant::from("separator".to_string()))],
            vec![],
        );
        let quit = make_node(
            4,
            vec![
                ("label", Variant::from("_Quit".to_string())),
                ("enabled", Variant::Bool(true)),
                ("disposition", Variant::from("alert".to_string())),
            ],
            vec![],
        );
        let root_var = make_node(0, vec![], vec![submenu, sep, quit]);

        let tree = parse_dbusmenu_layout_variant(&root_var).expect("parse dbusmenu tree");
        assert_eq!(tree.id, 0);
        assert_eq!(tree.children.len(), 3);
        assert_eq!(tree.children[0].label, "Input Method");
        assert!(tree.children[0].has_submenu);
        assert_eq!(tree.children[0].children.len(), 1);
        assert_eq!(tree.children[0].children[0].id, 21);
        assert_eq!(
            tree.children[0].children[0].toggle_type,
            TrayMenuToggleType::Radio
        );
        assert_eq!(tree.children[0].children[0].toggle_state, Some(true));
        assert!(tree.children[1].is_separator);
        assert_eq!(tree.children[2].label, "Quit");
        assert_eq!(tree.children[2].disposition.as_deref(), Some("alert"));
    }

    struct MockSniItem {
        activated_xy: Arc<AtomicI32>,
    }

    #[zbus::interface(name = "org.kde.StatusNotifierItem")]
    impl MockSniItem {
        #[zbus(property)]
        fn id(&self) -> &str {
            "fcitx5"
        }

        #[zbus(property)]
        fn title(&self) -> &str {
            "Fcitx5 Input Method"
        }

        #[zbus(property)]
        fn status(&self) -> &str {
            "Active"
        }

        #[zbus(property)]
        fn category(&self) -> &str {
            "SystemServices"
        }

        #[zbus(property)]
        fn icon_name(&self) -> &str {
            "input-keyboard"
        }

        #[zbus(property)]
        fn icon_pixmap(&self) -> Vec<(i32, i32, Vec<u8>)> {
            vec![(1, 1, vec![255, 0x39, 0xC5, 0xBB])]
        }

        #[zbus(property)]
        fn item_is_menu(&self) -> bool {
            false
        }

        #[zbus(property)]
        fn menu(&self) -> zbus::ObjectPath<'static> {
            zbus::ObjectPath::try_from("/MenuBar").unwrap()
        }

        fn activate(&self, x: i32, y: i32) {
            self.activated_xy.store(x * 1000 + y, Ordering::SeqCst);
        }

        fn secondary_activate(&self, _x: i32, _y: i32) {}
        fn context_menu(&self, _x: i32, _y: i32) {}
        fn scroll(&self, _delta: i32, _orientation: &str) {}
    }

    struct MockDbusMenu {
        clicked_id: Arc<AtomicI32>,
    }

    type MockMenuLayoutReply = (u32, (i32, HashMap<String, OwnedVariant>, Vec<OwnedVariant>));

    #[zbus::interface(name = "com.canonical.dbusmenu")]
    impl MockDbusMenu {
        fn about_to_show(&self, _id: i32) -> bool {
            false
        }

        fn get_layout(
            &self,
            parent_id: i32,
            _recursion_depth: i32,
            _property_names: Vec<String>,
        ) -> MockMenuLayoutReply {
            let mut item_props = Dict::new(&Signature::Str, &Signature::Variant);
            item_props
                .append(
                    Variant::from("label".to_string()),
                    Variant::Variant(Box::new(Variant::from("_Configure".to_string()))),
                )
                .unwrap();
            let leaf = Structure::builder()
                .add_field(42_i32)
                .append_field(Variant::Dict(item_props))
                .append_field(Variant::Array(Array::new(&Signature::Variant)))
                .build()
                .unwrap();

            let children = vec![OwnedVariant::try_from(Variant::Structure(leaf)).unwrap()];
            (7_u32, (parent_id, HashMap::new(), children))
        }

        fn event(&self, id: i32, event_id: &str, _data: OwnedVariant, _timestamp: u32) {
            if event_id == "clicked" {
                self.clicked_id.store(id, Ordering::SeqCst);
            }
        }
    }

    #[tokio::test]
    async fn watcher_item_client_dbusmenu_and_disconnect_pruning_work_on_private_bus() {
        let Ok(mut daemon) = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address=1"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
        else {
            return;
        };

        let stdout = daemon.stdout.take().unwrap();
        let mut reader = BufReader::new(stdout);
        let mut addr_line = String::new();
        if reader.read_line(&mut addr_line).await.unwrap_or(0) == 0 {
            return;
        }
        let bus_addr = addr_line.trim().to_string();
        if bus_addr.is_empty() {
            return;
        }

        let watcher_conn = zbus::connection::Builder::address(bus_addr.as_str())
            .build()
            .await
            .expect("connect watcher to private dbus-daemon");
        let watcher = StatusNotifierWatcherHandle::start_on_connection(watcher_conn)
            .await
            .expect("start StatusNotifierWatcher");
        let mut ev_rx = watcher.subscribe_events();

        // Spawn a separate client connection representing a tray app (Fcitx5)
        let activated_xy = Arc::new(AtomicI32::new(0));
        let clicked_id = Arc::new(AtomicI32::new(0));
        let app_conn = zbus::connection::Builder::address(bus_addr.as_str())
            .serve_at(
                "/StatusNotifierItem",
                MockSniItem {
                    activated_xy: Arc::clone(&activated_xy),
                },
            )
            .serve_at(
                "/MenuBar",
                MockDbusMenu {
                    clicked_id: Arc::clone(&clicked_id),
                },
            )
            .build()
            .await
            .expect("connect mock SNI app");

        // Register via `/StatusNotifierItem` object path (tests `Header::sender()` resolution!)
        let watcher_proxy = Proxy::new(
            &app_conn,
            SNI_WATCHER_KDE_BUS_NAME,
            SNI_WATCHER_OBJECT_PATH,
            SNI_WATCHER_KDE_BUS_NAME,
        )
        .await
        .unwrap();
        watcher_proxy
            .call::<_, _, ()>("RegisterStatusNotifierItem", &("/StatusNotifierItem",))
            .await
            .expect("RegisterStatusNotifierItem");

        let reg_ev = tokio::time::timeout(Duration::from_secs(2), ev_rx.recv())
            .await
            .expect("registration event timeout")
            .expect("registration event");
        assert!(matches!(reg_ev, SniWatcherEvent::ItemRegistered(_)));

        // Query full item snapshot + IconPixmap + DBusMenu layout + Activate + Event("clicked")
        let snaps = watcher.snapshot_all_items(24).await;
        assert_eq!(snaps.len(), 1);
        assert_eq!(snaps[0].id, "fcitx5");
        assert_eq!(snaps[0].title, "Fcitx5 Input Method");
        assert_eq!(
            snaps[0].icon_pixmap.as_ref().unwrap().rgba8,
            vec![0x39, 0xC5, 0xBB, 255]
        );
        assert_eq!(snaps[0].menu_path.as_deref(), Some("/MenuBar"));
        assert!(snaps[0].owner_pid.is_some());
        assert!(snaps[0].process_name.is_some());

        let item_client =
            SniItemClient::from_registered_id(watcher.connection().clone(), &snaps[0].registered_id)
                .unwrap();
        item_client.activate(12, 34).await.expect("Activate");
        assert_eq!(activated_xy.load(Ordering::SeqCst), 12_034);

        let menu_client = item_client.menu_client("/MenuBar").unwrap();
        let (rev, menu_tree) = menu_client.fetch_full_menu().await.expect("fetch_full_menu");
        assert_eq!(rev, 7);
        assert_eq!(menu_tree.children.len(), 1);
        assert_eq!(menu_tree.children[0].id, 42);
        assert_eq!(menu_tree.children[0].label, "Configure");

        menu_client.click_item(42).await.expect("click menu item");
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(clicked_id.load(Ordering::SeqCst), 42);

        // Close the tray app D-Bus connection and verify `NameOwnerChanged` auto-prunes it!
        drop(watcher_proxy);
        let _ = app_conn.close().await;

        let unreg_ev = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(SniWatcherEvent::ItemUnregistered(id)) = ev_rx.recv().await {
                    return id;
                }
            }
        })
        .await
        .expect("NameOwnerChanged auto-prune timeout");
        assert!(unreg_ev.ends_with("/StatusNotifierItem"));
        assert!(watcher.registered_items().await.is_empty());

        let _ = daemon.kill().await;
    }

    #[test]
    fn sni_pixmap_bounds_and_dbusmenu_depth_node_caps_work() {
        // 1. Overflowing, negative, zero, oversized (>512), and truncated pixmaps must be rejected cleanly
        assert!(SniIconPixmap::from_argb32_network_order(0, 16, &[0; 64]).is_none());
        assert!(SniIconPixmap::from_argb32_network_order(-4, 16, &[0; 256]).is_none());
        assert!(SniIconPixmap::from_argb32_network_order(i32::MAX, i32::MAX, &[]).is_none());
        assert!(SniIconPixmap::from_argb32_network_order(513, 16, &vec![0; 513 * 16 * 4]).is_none());
        assert!(SniIconPixmap::from_argb32_network_order(16, 16, &[0; 100]).is_none());

        let valid_24 = SniIconPixmap::from_argb32_network_order(24, 24, &vec![255; 24 * 24 * 4]);
        assert!(valid_24.is_some());

        // 2. DBusMenu recursion depth cap (>16) and total node count cap (512)
        fn make_nested_menu(depth: usize) -> OwnedVariant {
            let children: Vec<OwnedVariant> = if depth == 0 {
                Vec::new()
            } else {
                vec![make_nested_menu(depth - 1)]
            };
            let props: HashMap<String, OwnedVariant> = HashMap::new();
            OwnedVariant::try_from(zbus::Variant::from((
                depth as i32,
                props,
                children,
            )))
            .unwrap()
        }
        let deep_tree = make_nested_menu(24);
        let parsed = parse_dbusmenu_layout_owned(&deep_tree).unwrap();
        let mut cursor = &parsed;
        let mut actual_depth = 0usize;
        while let Some(next) = cursor.children.first() {
            actual_depth += 1;
            cursor = next;
        }
        assert_eq!(actual_depth, MAX_MENU_RECURSION_DEPTH);

        // Wide menu exceeding MAX_MENU_TOTAL_NODES (512) is capped cleanly
        let wide_children: Vec<OwnedVariant> = (1..=600)
            .map(|id| {
                let props: HashMap<String, OwnedVariant> = HashMap::new();
                let empty_children: Vec<OwnedVariant> = Vec::new();
                OwnedVariant::try_from(zbus::Variant::from((id, props, empty_children)))
                    .unwrap()
            })
            .collect();
        let root_props: HashMap<String, OwnedVariant> = HashMap::new();
        let top = parse_dbusmenu_top_tuple(0, &root_props, &wide_children);
        assert_eq!(top.children.len(), MAX_MENU_TOTAL_NODES - 1);
    }

    struct TempProcRoot(std::path::PathBuf);

    impl TempProcRoot {
        fn new(tag: &str) -> Self {
            let unique = format!(
                "niridesk_sni_proc_{}_{}_{}",
                tag,
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos()
            );
            let path = std::env::temp_dir().join(unique);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn write_pid(&self, pid: u32, comm: &str, cmdline: &[&str], exe_target: Option<&str>) {
            let dir = self.0.join(pid.to_string());
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("comm"), format!("{comm}\n")).unwrap();
            if !cmdline.is_empty() {
                let mut raw = Vec::new();
                for arg in cmdline {
                    raw.extend_from_slice(arg.as_bytes());
                    raw.push(0);
                }
                std::fs::write(dir.join("cmdline"), raw).unwrap();
            }
            if let Some(target) = exe_target {
                #[cfg(unix)]
                let _ = std::os::unix::fs::symlink(target, dir.join("exe"));
            }
        }
    }

    impl Drop for TempProcRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn resolves_informative_process_name_from_proc_and_handles_generic_interpreters() {
        let root = TempProcRoot::new("resolve");

        // 1. Direct non-generic comm name
        root.write_pid(100, "fcitx5", &["/usr/bin/fcitx5"], None);
        assert_eq!(
            resolve_process_name_from_proc_in(&root.0, 100).as_deref(),
            Some("fcitx5")
        );

        // 2. Generic python3 -> script basename
        root.write_pid(
            101,
            "python3",
            &["/usr/bin/python3", "/usr/bin/blueman-applet"],
            Some("/usr/bin/python3.13"),
        );
        assert_eq!(
            resolve_process_name_from_proc_in(&root.0, 101).as_deref(),
            Some("blueman-applet")
        );

        // 3. Generic MainThread (e.g. Chromium/Electron/Rust thread name) -> cmdline binary
        root.write_pid(
            102,
            "MainThread",
            &["/usr/bin/discord", "--start-minimized"],
            None,
        );
        assert_eq!(
            resolve_process_name_from_proc_in(&root.0, 102).as_deref(),
            Some("discord")
        );

        // 4. Generic wine64-preloader -> Windows exe basename with backslash separator
        root.write_pid(
            103,
            "wine64-preloader",
            &[
                "wine64-preloader",
                r"C:\Games\AzurPromilia\AzurPromilia.exe",
            ],
            None,
        );
        assert_eq!(
            resolve_process_name_from_proc_in(&root.0, 103).as_deref(),
            Some("AzurPromilia.exe")
        );

        // 5. Generic electron with app.asar -> parent directory name
        root.write_pid(
            104,
            "electron",
            &["/usr/lib/electron34/electron", "/usr/lib/vesktop/app.asar"],
            Some("/usr/lib/electron34/electron"),
        );
        assert_eq!(
            resolve_process_name_from_proc_in(&root.0, 104).as_deref(),
            Some("vesktop")
        );

        // 6. Generic node with unhelpful cmdline -> falls back to exe stem
        root.write_pid(
            105,
            "node",
            &["node", "--inspect"],
            Some("/opt/mytray/mytray-daemon"),
        );
        assert_eq!(
            resolve_process_name_from_proc_in(&root.0, 105).as_deref(),
            Some("mytray-daemon")
        );

        // 7. Generic java -jar -> jar basename
        root.write_pid(
            106,
            "java",
            &["/usr/bin/java", "-jar", "/opt/tools/sync-tray.jar"],
            None,
        );
        assert_eq!(
            resolve_process_name_from_proc_in(&root.0, 106).as_deref(),
            Some("sync-tray.jar")
        );

        // 8. Truncated 15-byte comm recovers full exe filename
        root.write_pid(
            107,
            "telegram-deskto",
            &[],
            Some("/usr/bin/telegram-desktop"),
        );
        assert_eq!(
            resolve_process_name_from_proc_in(&root.0, 107).as_deref(),
            Some("telegram-desktop")
        );

        // 9. Missing PID returns None
        assert_eq!(resolve_process_name_from_proc_in(&root.0, 9999), None);
    }

    #[test]
    fn sni_item_snapshot_serde_is_backwards_compatible_without_pid_or_process_name() {
        let legacy_json = r#"{
            "registered_id": ":1.42/StatusNotifierItem",
            "bus_name": ":1.42",
            "object_path": "/StatusNotifierItem",
            "interface_name": "org.kde.StatusNotifierItem",
            "id": "fcitx",
            "title": "Fcitx5",
            "status": "active",
            "category": "system_services",
            "icon_name": "fcitx-kbd",
            "icon_theme_path": null,
            "icon_pixmap": null,
            "overlay_icon_name": null,
            "attention_icon_name": null,
            "tooltip": null,
            "item_is_menu": false,
            "menu_path": "/MenuBar"
        }"#;

        let snap: SniItemSnapshot =
            serde_json::from_str(legacy_json).expect("legacy JSON must deserialize cleanly");
        assert_eq!(snap.id, "fcitx");
        assert_eq!(snap.owner_pid, None);
        assert_eq!(snap.process_name, None);
    }
}
