//! Pure `zbus` async client for `org.bluez` (adapters, paired/connected devices, Battery1).
//!
//! Background snapshots neither start BlueZ nor change adapter or daemon state.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use zbus::{Connection, OwnedObjectPath, OwnedVariant, Proxy};

use super::{
    DBUS_CALL_TIMEOUT, DBUS_CONNECT_TIMEOUT, DBUS_LONG_TIMEOUT, DbusServiceError,
    is_bidi_or_format_char, sanitize_display_text, variant_as_bool, variant_as_str, variant_as_u8,
    with_dbus_timeout,
};

const MAX_BLUEZ_MANAGED_OBJECTS: usize = 2048;
const MAX_BLUEZ_DEVICES: usize = 256;
const MAX_BT_NAME_CHARS: usize = 128;
const MAX_BT_ADDR_CHARS: usize = 64;
const MAX_BT_ICON_CHARS: usize = 128;
const MAX_BT_PATH_BYTES: usize = 256;

#[inline]
pub(super) fn is_valid_bluez_path(path: &str) -> bool {
    path.strip_prefix("/org/bluez/")
        .is_some_and(|rest| !rest.is_empty())
        && path.len() <= MAX_BT_PATH_BYTES
        && !path
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || is_bidi_or_format_char(c))
}

// ============================================================================
// 2. BlueZ (`org.bluez`, System Bus — `/org/bluez/hci0` + `org.bluez.Battery1`)
// ============================================================================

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

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BluetoothSnapshot {
    pub adapter: Option<BluetoothAdapterInfo>,
    pub devices: Vec<BluetoothDeviceInfo>,
}

type ManagedObjectsMap = HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedVariant>>>;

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

    /// Fetch adapter state + all paired/discovered devices + `org.bluez.Battery1` percentages
    /// in a single atomic `ObjectManager.GetManagedObjects` call.
    pub async fn snapshot(&self) -> Result<BluetoothSnapshot, DbusServiceError> {
        let objects: ManagedObjectsMap =
            with_dbus_timeout(DBUS_CALL_TIMEOUT, "BlueZ GetManagedObjects", async {
                let service = super::passive::Service::existing(&self.conn, "org.bluez").await?;
                let om = service
                    .proxy("/", "org.freedesktop.DBus.ObjectManager")
                    .await?;
                let objects = om
                    .call_with_flags(
                        "GetManagedObjects",
                        zbus::proxy::MethodFlags::NO_AUTO_START,
                        &(),
                    )
                    .await?
                    .ok_or_else(|| DbusServiceError::Rejected("BlueZ did not reply".into()))?;
                service.verify().await?;
                Ok(objects)
            })
            .await?;

        let mut adapter: Option<BluetoothAdapterInfo> = None;
        let mut devices: Vec<BluetoothDeviceInfo> = Vec::new();

        for (path, ifaces) in objects.iter().take(MAX_BLUEZ_MANAGED_OBJECTS) {
            if let Some(ad) = ifaces.get("org.bluez.Adapter1") {
                let raw_alias = ad
                    .get("Alias")
                    .and_then(variant_as_str)
                    .unwrap_or_else(|| "hci0".into());
                let alias = sanitize_display_text(&raw_alias, MAX_BT_NAME_CHARS);
                let candidate = BluetoothAdapterInfo {
                    object_path: path.to_string(),
                    address: ad
                        .get("Address")
                        .and_then(variant_as_str)
                        .map(|s| sanitize_display_text(&s, MAX_BT_ADDR_CHARS))
                        .unwrap_or_default(),
                    alias: if alias.is_empty() {
                        "hci0".into()
                    } else {
                        alias
                    },
                    powered: ad.get("Powered").and_then(variant_as_bool).unwrap_or(false),
                    discovering: ad
                        .get("Discovering")
                        .and_then(variant_as_bool)
                        .unwrap_or(false),
                };
                if adapter.is_none() || path.as_str() == "/org/bluez/hci0" {
                    adapter = Some(candidate);
                }
            }

            if let Some(dev) = ifaces.get("org.bluez.Device1") {
                let address = dev
                    .get("Address")
                    .and_then(variant_as_str)
                    .map(|s| sanitize_display_text(&s, MAX_BT_ADDR_CHARS))
                    .unwrap_or_default();
                let name = dev
                    .get("Alias")
                    .and_then(variant_as_str)
                    .map(|s| sanitize_display_text(&s, MAX_BT_NAME_CHARS))
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        dev.get("Name")
                            .and_then(variant_as_str)
                            .map(|s| sanitize_display_text(&s, MAX_BT_NAME_CHARS))
                            .filter(|s| !s.is_empty())
                    })
                    .unwrap_or_else(|| address.clone());
                if name.is_empty() {
                    continue;
                }
                let icon = dev
                    .get("Icon")
                    .and_then(variant_as_str)
                    .map(|s| sanitize_display_text(&s, MAX_BT_ICON_CHARS))
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "network-bluetooth-symbolic".into());
                let paired = dev.get("Paired").and_then(variant_as_bool).unwrap_or(false);
                let trusted = dev
                    .get("Trusted")
                    .and_then(variant_as_bool)
                    .unwrap_or(false);
                let connected = dev
                    .get("Connected")
                    .and_then(variant_as_bool)
                    .unwrap_or(false);
                let battery_percent = ifaces
                    .get("org.bluez.Battery1")
                    .and_then(|b| b.get("Percentage"))
                    .and_then(variant_as_u8)
                    .filter(|percentage| *percentage <= 100);

                devices.push(BluetoothDeviceInfo {
                    object_path: path.to_string(),
                    address,
                    name,
                    icon,
                    paired,
                    trusted,
                    connected,
                    battery_percent,
                });
            }
        }

        devices.sort_by(|a, b| {
            b.connected
                .cmp(&a.connected)
                .then_with(|| b.paired.cmp(&a.paired))
                .then_with(|| a.name.cmp(&b.name))
        });
        devices.truncate(MAX_BLUEZ_DEVICES);

        Ok(BluetoothSnapshot { adapter, devices })
    }

    async fn resolve_adapter_path(&self) -> Result<String, DbusServiceError> {
        if let Ok(snap) = self.snapshot().await
            && let Some(ad) = snap.adapter
            && is_valid_bluez_path(&ad.object_path)
        {
            return Ok(ad.object_path);
        }
        Ok("/org/bluez/hci0".into())
    }

    /// Power on/off `/org/bluez/hci0` (`org.bluez.Adapter1.Powered`).
    pub async fn set_powered(&self, powered: bool) -> Result<(), DbusServiceError> {
        with_dbus_timeout(DBUS_CALL_TIMEOUT, "BlueZ set_powered", async {
            let path = self.resolve_adapter_path().await?;
            let proxy =
                Proxy::new(&self.conn, "org.bluez", path.as_str(), "org.bluez.Adapter1").await?;
            proxy.set_property("Powered", powered).await?;
            Ok(())
        })
        .await
    }

    /// Start or stop Bluetooth peripheral discovery on `/org/bluez/hci0`.
    pub async fn set_discovery(&self, active: bool) -> Result<(), DbusServiceError> {
        with_dbus_timeout(DBUS_CALL_TIMEOUT, "BlueZ set_discovery", async {
            let path = self.resolve_adapter_path().await?;
            let proxy =
                Proxy::new(&self.conn, "org.bluez", path.as_str(), "org.bluez.Adapter1").await?;
            if active {
                proxy.call::<_, _, ()>("StartDiscovery", &()).await?;
            } else {
                let _: Result<(), _> = proxy.call("StopDiscovery", &()).await;
            }
            Ok(())
        })
        .await
    }

    async fn resolve_device_path(&self, path_or_addr: &str) -> Result<String, DbusServiceError> {
        if path_or_addr.starts_with("/org/bluez/") {
            if !is_valid_bluez_path(path_or_addr) {
                return Err(DbusServiceError::Rejected(
                    "invalid BlueZ device object path".into(),
                ));
            }
            return Ok(path_or_addr.to_string());
        }
        let snap = self.snapshot().await?;
        snap.devices
            .into_iter()
            .find(|d| d.address.eq_ignore_ascii_case(path_or_addr))
            .map(|d| d.object_path)
            .ok_or_else(|| {
                DbusServiceError::Rejected(format!(
                    "Bluetooth device not found: {}",
                    sanitize_display_text(path_or_addr, MAX_BT_ADDR_CHARS)
                ))
            })
    }

    async fn device_proxy(&self, path_or_addr: &str) -> Result<Proxy<'_>, DbusServiceError> {
        let obj_path = self.resolve_device_path(path_or_addr).await?;
        Ok(Proxy::new(&self.conn, "org.bluez", obj_path, "org.bluez.Device1").await?)
    }

    pub async fn connect_device(&self, path_or_addr: &str) -> Result<(), DbusServiceError> {
        with_dbus_timeout(DBUS_LONG_TIMEOUT, "BlueZ Connect", async {
            let proxy = self.device_proxy(path_or_addr).await?;
            proxy.call::<_, _, ()>("Connect", &()).await?;
            Ok(())
        })
        .await
    }

    pub async fn disconnect_device(&self, path_or_addr: &str) -> Result<(), DbusServiceError> {
        with_dbus_timeout(DBUS_CALL_TIMEOUT, "BlueZ Disconnect", async {
            let proxy = self.device_proxy(path_or_addr).await?;
            proxy.call::<_, _, ()>("Disconnect", &()).await?;
            Ok(())
        })
        .await
    }

    /// Initiate BlueZ pairing (`org.bluez.Device1.Pair`) for a device object path or MAC address.
    pub async fn pair_device(&self, object_path: &str) -> Result<(), DbusServiceError> {
        with_dbus_timeout(DBUS_LONG_TIMEOUT, "BlueZ Pair", async {
            let proxy = self.device_proxy(object_path).await?;
            proxy.call::<_, _, ()>("Pair", &()).await?;
            Ok(())
        })
        .await
    }

    /// Update `org.bluez.Device1.Trusted` for a Bluetooth peripheral.
    pub async fn set_device_trusted(
        &self,
        object_path: &str,
        trusted: bool,
    ) -> Result<(), DbusServiceError> {
        with_dbus_timeout(DBUS_CALL_TIMEOUT, "BlueZ set Trusted", async {
            let proxy = self.device_proxy(object_path).await?;
            proxy.set_property("Trusted", trusted).await?;
            Ok(())
        })
        .await
    }

    /// Remove/unpair a Bluetooth peripheral via `org.bluez.Adapter1.RemoveDevice`.
    pub async fn remove_device(&self, object_path: &str) -> Result<(), DbusServiceError> {
        with_dbus_timeout(DBUS_CALL_TIMEOUT, "BlueZ RemoveDevice", async {
            let dev_path = self.resolve_device_path(object_path).await?;
            let adapter_path = dev_path
                .rsplit_once("/dev_")
                .map(|(prefix, _)| prefix.to_string())
                .filter(|p| is_valid_bluez_path(p))
                .unwrap_or_else(|| "/org/bluez/hci0".to_string());
            let dev_obj = OwnedObjectPath::try_from(dev_path.as_str()).map_err(|err| {
                DbusServiceError::Rejected(format!("invalid BlueZ device path {dev_path}: {err}"))
            })?;
            let adapter_proxy =
                Proxy::new(&self.conn, "org.bluez", adapter_path, "org.bluez.Adapter1").await?;
            adapter_proxy
                .call::<_, _, ()>("RemoveDevice", &(dev_obj,))
                .await?;
            Ok(())
        })
        .await
    }
}
