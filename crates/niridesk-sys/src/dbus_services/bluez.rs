//! BlueZ runtime controls. Passive snapshots never start the service.
//! Studio operates on reviewed, adapter-bound objects, never on names,
//! arbitrary addresses or a default controller. No daemon configuration,
//! pairing credentials or secret agent registration belongs here.

mod bus;
mod discovery;
mod graph;
mod policy;
#[cfg(test)]
mod tests;
mod transaction;

use super::{
    DBUS_CALL_TIMEOUT, DBUS_CONNECT_TIMEOUT, DbusServiceError, is_bidi_or_format_char,
    with_dbus_timeout,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::{Duration, Instant};
use zbus::Connection;

pub use discovery::{Discovery, Stop};
pub use transaction::{Change, Receipt, Request};

const READ: Duration = Duration::from_secs(6);
const FRESH: Duration = Duration::from_secs(60);
static WRITER: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub(super) fn is_valid_bluez_path(path: &str) -> bool {
    path.strip_prefix("/org/bluez/")
        .is_some_and(|rest| !rest.is_empty())
        && path.len() <= 256
        && !path
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || is_bidi_or_format_char(c))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BluetoothAdapterInfo {
    pub object_path: String,
    pub address: String,
    pub alias: String,
    pub powered: bool,
    pub discovering: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BluetoothDeviceInfo {
    pub object_path: String,
    pub address: String,
    pub name: String,
    pub icon: String,
    pub paired: bool,
    pub trusted: bool,
    pub connected: bool,
    pub battery_percent: Option<u8>,
}

/// Public status for the Shell, dashboard and battery hub. Display fields
/// cannot be converted back to a mutation capability.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BluetoothSnapshot {
    #[serde(default)]
    pub adapters: Vec<BluetoothAdapterInfo>,
    pub devices: Vec<BluetoothDeviceInfo>,
    #[serde(default)]
    pub incomplete: bool,
}

impl BluetoothSnapshot {
    /// No verified controller is not evidence that Bluetooth is off.
    pub fn powered(&self) -> Option<bool> {
        (!self.incomplete && !self.adapters.is_empty())
            .then(|| self.adapters.iter().any(|a| a.powered))
    }
}

#[derive(Clone)]
pub struct BluezClient {
    conn: Connection,
}

impl BluezClient {
    pub fn new(conn: Connection) -> Self {
        Self { conn }
    }

    pub async fn connect_system() -> Result<Self, DbusServiceError> {
        let conn = with_dbus_timeout(DBUS_CONNECT_TIMEOUT, "BlueZ connect_system", async {
            super::passive::connect_local().await
        })
        .await?;
        Ok(Self::new(conn))
    }

    pub async fn snapshot(&self) -> Result<BluetoothSnapshot, DbusServiceError> {
        with_dbus_timeout(DBUS_CALL_TIMEOUT, "BlueZ GetManagedObjects", async {
            bus::read(&self.conn)
                .await
                .map(|data| data.snapshot())
                .map_err(|_| DbusServiceError::Rejected("Bluetooth status unavailable".into()))
        })
        .await
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Power(bool),
    Scan,
    Connect,
    Disconnect,
    Pair,
    Trust(bool),
    Forget,
}

/// Expose only fixed categories. BlueZ or a pairing agent may return raw
/// device identifiers and authentication details in its error strings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Issue {
    Unavailable,
    Permission,
    Session,
    Incomplete,
    Busy,
    Changed,
    PowerOff,
    Occupied,
    ProtectedInput,
    UnknownInput,
    Blocked,
    PairFirst,
    ScanFirst,
    Discovering,
    Cancelled,
    Authentication,
    Unsupported,
    Failed,
    Timeout,
    Unverified,
}

#[derive(Clone, PartialEq, Eq)]
struct Authority {
    bus: String,
    owner: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Input,
    Other,
    Unknown,
}

#[derive(Clone)]
pub struct Device {
    info: BluetoothDeviceInfo,
    address_type: String,
    kind: Kind,
    blocked: bool,
    bonded: Option<bool>,
    signal: Option<i16>,
    observed: Option<Instant>,
}

impl Device {
    pub fn info(&self) -> &BluetoothDeviceInfo {
        &self.info
    }
    pub fn is_input(&self) -> bool {
        self.kind == Kind::Input
    }
    pub fn is_blocked(&self) -> bool {
        self.blocked
    }
    pub fn discovered(&self) -> bool {
        self.observed.is_some_and(|seen| seen.elapsed() < FRESH)
    }
}

#[derive(Clone)]
struct Group {
    authority: Authority,
    info: BluetoothAdapterInfo,
    address_type: String,
    devices: Vec<Device>,
    incomplete: bool,
}

#[derive(Clone)]
pub struct Adapter(Arc<Group>);

impl Adapter {
    pub fn info(&self) -> &BluetoothAdapterInfo {
        &self.0.info
    }
    pub fn devices(&self) -> &[Device] {
        &self.0.devices
    }
    pub fn incomplete(&self) -> bool {
        self.0.incomplete
    }
}

#[derive(Clone)]
pub struct Catalog {
    adapters: Vec<Adapter>,
    incomplete: bool,
}

impl Catalog {
    pub fn adapters(&self) -> &[Adapter] {
        &self.adapters
    }
    pub fn incomplete(&self) -> bool {
        self.incomplete
    }
}

pub async fn catalog() -> Result<Catalog, Issue> {
    tokio::time::timeout(READ, async {
        let conn = bus::local().await?;
        bus::read(&conn).await
    })
    .await
    .map_err(|_| Issue::Timeout)?
}
