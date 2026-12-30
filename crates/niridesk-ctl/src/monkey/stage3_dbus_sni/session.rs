//! Read-only preflight for the stress suite. Bind the IPC peer to the unique
//! owners of both D-Bus services. Keep this connection through stage 3, recheck
//! ownership, and address bursts only to the captured unique names. Neither
//! owner lookup activates missing services. No desktop effects on refusal.

use super::{MonkeyConfig, MonkeyHarnessError};
use std::time::Duration;
use zbus::{Connection, fdo::DBusProxy, names::BusName};

const DEADLINE: Duration = Duration::from_secs(3);
const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
const WATCHER: &str = "org.kde.StatusNotifierWatcher";

pub(in crate::monkey) struct Services {
    pub(super) connection: Connection,
    pub(super) address: String,
    pub(super) notifications: String,
    pub(super) watcher: String,
    pid: u32,
}

async fn owner(bus: &DBusProxy<'_>, name: &str, pid: u32) -> Option<String> {
    let name = BusName::try_from(name).ok()?;
    let unique = bus.get_name_owner(name.clone()).await.ok()?;
    if bus
        .get_connection_unix_process_id((&unique).into())
        .await
        .ok()?
        != pid
        || bus.get_connection_unix_user((&unique).into()).await.ok()? != niridesk_fs::real_uid()
        || bus.get_name_owner(name).await.ok()? != unique
    {
        return None;
    }
    Some(unique.to_string())
}

async fn identities(connection: &Connection, pid: u32) -> Option<(String, String)> {
    let bus = DBusProxy::new(connection).await.ok()?;
    Some((
        owner(&bus, NOTIFICATIONS, pid).await?,
        owner(&bus, WATCHER, pid).await?,
    ))
}

impl Services {
    async fn open(address: String, pid: u32) -> Option<Self> {
        let connection = zbus::connection::Builder::address(address.as_str())
            .method_timeout(DEADLINE)
            .build()
            .await
            .ok()?;
        let (notifications, watcher) = identities(&connection, pid).await?;
        Some(Self {
            connection,
            address,
            notifications,
            watcher,
            pid,
        })
    }

    /// Each synthetic item has its own connection. The bus socket may have
    /// been rebound since preflight, so compare the broker and both owners.
    pub(super) async fn verify(&self, conn: &Connection) -> Result<(), MonkeyHarnessError> {
        if conn.server_guid() == self.connection.server_guid()
            && let Ok(Some((notifications, watcher))) =
                tokio::time::timeout(DEADLINE, identities(conn, self.pid)).await
            && notifications == self.notifications
            && watcher == self.watcher
        {
            return Ok(());
        }
        Err(MonkeyHarnessError::Isolation)
    }
}

/// Production has no in-process daemon. Only tests may use their own mock
/// broker, exactly the sibling of that mock IPC socket. Check real credentials
/// in both cases, so the synthetic services cannot delegate to the desktop.
pub(in crate::monkey) async fn preflight(
    config: &MonkeyConfig,
    pid: u32,
) -> Result<Services, MonkeyHarnessError> {
    let address = address(config, pid).ok_or(MonkeyHarnessError::Isolation)?;
    tokio::time::timeout(DEADLINE, Services::open(address, pid))
        .await
        .ok()
        .flatten()
        .ok_or(MonkeyHarnessError::Isolation)
}

fn address(config: &MonkeyConfig, pid: u32) -> Option<String> {
    if pid == std::process::id() {
        #[cfg(test)]
        if !config.wayland_input {
            let dir = config.socket_path.parent()?;
            use zbus::address::transport::{Unix, UnixSocket};
            let expected = Unix::new(UnixSocket::File(dir.join("private-dbus.sock"))).to_string();
            return config.dbus_address.clone().filter(|addr| addr == &expected);
        }
        return None;
    }
    let addr = niridesk_fs::probe::session_bus(config.dbus_address.as_deref())?;
    niridesk_ipc::nested::verified_display()?;
    Some(addr)
}
