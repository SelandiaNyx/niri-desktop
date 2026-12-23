//! Pure `zbus` async D-Bus clients and desktop agents for system & session orchestration.
//!
//! Manages `NetworkManagerClient` (Wi-Fi/VPN), `BluezClient` (adapters/devices/pairing),
//! `PowerProfilesClient` & `PerfOrchestrator`, `MprisController`, `LogindManager` / `InhibitGuard`,
//! and `PolkitAgentRegistration` (`POLKIT_AGENT_OBJECT_PATH`) for interactive privilege elevation.
//! Does NOT own `/proc`/DRM hardware telemetry (`hardware.rs`), `systemd` unit files (`systemd_ctrl.rs`),
//! or raw Linux-PAM FFI (`pam.rs`).
//! Degradation invariant: unavailable optional daemons surface typed `DbusServiceError` values cleanly.

use std::collections::HashMap;
use std::env;
use std::path::Path;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use niridesk_ipc::{MediaCommand, PerfMode};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use zbus::export::futures_core::Stream;
use zbus::{Connection, ObjectPath, OwnedFd, OwnedObjectPath, OwnedVariant, Proxy, Variant};

use crate::audio::AudioController;
use crate::niri::{NiriClient, NiriWindow};

#[derive(Debug, Error)]
pub enum DbusServiceError {
    #[error("D-Bus error: {0}")]
    Zbus(#[from] zbus::Error),

    #[error("D-Bus standard interface error: {0}")]
    Fdo(#[from] zbus::fdo::Error),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("service operation unavailable or rejected: {0}")]
    Rejected(String),
}

async fn next_stream_item<S: Stream + Unpin>(stream: &mut S) -> Option<S::Item> {
    std::future::poll_fn(|cx| Pin::new(&mut *stream).poll_next(cx)).await
}

fn variant_as_str(v: &OwnedVariant) -> Option<String> {
    <&str>::try_from(v)
        .map(ToOwned::to_owned)
        .ok()
        .or_else(|| String::try_from(v.clone()).ok())
}

fn variant_as_bool(v: &OwnedVariant) -> Option<bool> {
    bool::try_from(v).ok()
}

fn variant_as_u8(v: &OwnedVariant) -> Option<u8> {
    u8::try_from(v).ok()
}

fn variant_as_u32(v: &OwnedVariant) -> Option<u32> {
    u32::try_from(v).ok()
}

fn variant_as_i64(v: &OwnedVariant) -> Option<i64> {
    i64::try_from(v)
        .ok()
        .or_else(|| u64::try_from(v).ok().and_then(|u| i64::try_from(u).ok()))
}

// ============================================================================
// 1. NetworkManager (`org.freedesktop.NetworkManager`, System Bus)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WifiSecurity {
    Open,
    Wep,
    Wpa2,
    Wpa3,
    Enterprise,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WifiAccessPoint {
    pub ap_path: String,
    pub device_path: String,
    pub ssid: String,
    pub signal_percent: u8,
    pub security: WifiSecurity,
    pub frequency_mhz: u32,
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkStatus {
    /// NetworkManager `NMState` (`70` = `NM_STATE_CONNECTED_GLOBAL`).
    pub nm_state: u32,
    pub connected: bool,
    pub connectivity: u32,
    pub primary_connection_type: String,
    pub wifi_enabled: bool,
    pub wifi_hardware_enabled: bool,
    pub active_ssid: Option<String>,
    pub vpn_active: bool,
    pub active_vpn_names: Vec<String>,
}

#[derive(Clone)]
pub struct NetworkManagerClient {
    conn: Connection,
}

impl NetworkManagerClient {
    pub fn new(conn: Connection) -> Self {
        Self { conn }
    }

    pub async fn connect_system() -> Result<Self, DbusServiceError> {
        Ok(Self::new(Connection::system().await?))
    }

    async fn nm_proxy(&self) -> Result<Proxy<'_>, DbusServiceError> {
        Ok(Proxy::new(
            &self.conn,
            "org.freedesktop.NetworkManager",
            "/org/freedesktop/NetworkManager",
            "org.freedesktop.NetworkManager",
        )
        .await?)
    }

    /// Query global connection state, Wi-Fi radio switches, active SSID, and VPN/Tailscale status.
    pub async fn status(&self) -> Result<NetworkStatus, DbusServiceError> {
        let proxy = self.nm_proxy().await?;
        let nm_state: u32 = proxy.get_property("State").await.unwrap_or(0);
        let connectivity: u32 = proxy.get_property("Connectivity").await.unwrap_or(0);
        let primary_connection_type: String = proxy
            .get_property("PrimaryConnectionType")
            .await
            .unwrap_or_default();
        let wifi_enabled: bool = proxy.get_property("WirelessEnabled").await.unwrap_or(false);
        let wifi_hardware_enabled: bool = proxy
            .get_property("WirelessHardwareEnabled")
            .await
            .unwrap_or(true);

        let active_ssid = if wifi_enabled {
            self.active_wifi_ssid().await
        } else {
            None
        };

        let active_vpn_names = self.vpn_connections().await.unwrap_or_default();
        let vpn_active = !active_vpn_names.is_empty();

        Ok(NetworkStatus {
            nm_state,
            connected: nm_state >= 50,
            connectivity,
            primary_connection_type,
            wifi_enabled,
            wifi_hardware_enabled,
            active_ssid,
            vpn_active,
            active_vpn_names,
        })
    }

    /// Lightweight query of only the currently associated Wi-Fi SSID (avoids full AP scan).
    async fn active_wifi_ssid(&self) -> Option<String> {
        let wifi_devs = self.wifi_device_paths().await.ok()?;
        for dev_path in wifi_devs {
            let Ok(wireless) = Proxy::new(
                &self.conn,
                "org.freedesktop.NetworkManager",
                dev_path.as_str(),
                "org.freedesktop.NetworkManager.Device.Wireless",
            )
            .await
            else {
                continue;
            };
            let Ok(ap_path) = wireless.get_property::<OwnedObjectPath>("ActiveAccessPoint").await else {
                continue;
            };
            if ap_path.as_str() == "/" {
                continue;
            }
            let Ok(ap_proxy) = Proxy::new(
                &self.conn,
                "org.freedesktop.NetworkManager",
                ap_path.as_str(),
                "org.freedesktop.NetworkManager.AccessPoint",
            )
            .await
            else {
                continue;
            };
            if let Ok(raw_ssid) = ap_proxy.get_property::<Vec<u8>>("Ssid").await {
                let ssid = String::from_utf8_lossy(&raw_ssid).trim().to_string();
                if !ssid.is_empty() {
                    return Some(ssid);
                }
            }
        }
        None
    }

    /// Toggle Wi-Fi radio (`WirelessEnabled` property on `org.freedesktop.NetworkManager`).
    pub async fn set_wifi_enabled(&self, enabled: bool) -> Result<(), DbusServiceError> {
        let proxy = self.nm_proxy().await?;
        proxy.set_property("WirelessEnabled", enabled).await?;
        Ok(())
    }

    async fn wifi_device_paths(&self) -> Result<Vec<OwnedObjectPath>, DbusServiceError> {
        let proxy = self.nm_proxy().await?;
        let devices: Vec<OwnedObjectPath> = proxy.call("GetDevices", &()).await?;
        let mut set = JoinSet::new();
        for (idx, dev_path) in devices.into_iter().enumerate() {
            let conn = self.conn.clone();
            set.spawn(async move {
                let dev_proxy = Proxy::new(
                    &conn,
                    "org.freedesktop.NetworkManager",
                    dev_path.as_str(),
                    "org.freedesktop.NetworkManager.Device",
                )
                .await
                .ok()?;
                // `NM_DEVICE_TYPE_WIFI = 2`
                (dev_proxy.get_property::<u32>("DeviceType").await.ok() == Some(2))
                    .then_some((idx, dev_path))
            });
        }
        let mut indexed = Vec::new();
        while let Some(res) = set.join_next().await {
            if let Ok(Some(item)) = res {
                indexed.push(item);
            }
        }
        indexed.sort_by_key(|(idx, _)| *idx);
        Ok(indexed.into_iter().map(|(_, p)| p).collect())
    }

    /// Trigger an asynchronous background Wi-Fi AP scan across all wireless adapters.
    pub async fn request_wifi_scan(&self) -> Result<(), DbusServiceError> {
        for dev_path in self.wifi_device_paths().await? {
            let wireless = Proxy::new(
                &self.conn,
                "org.freedesktop.NetworkManager",
                dev_path.as_str(),
                "org.freedesktop.NetworkManager.Device.Wireless",
            )
            .await?;
            let opts: HashMap<&str, Variant<'_>> = HashMap::new();
            let _: Result<(), _> = wireless.call("RequestScan", &(opts,)).await;
        }
        Ok(())
    }

    /// Enumerate visible Wi-Fi access points deduplicated by `(ssid, security)` and sorted active/strongest first.
    pub async fn list_access_points(&self) -> Result<Vec<WifiAccessPoint>, DbusServiceError> {
        let mut best_by_ssid: HashMap<(String, WifiSecurity), WifiAccessPoint> = HashMap::new();

        for dev_path in self.wifi_device_paths().await? {
            let wireless = Proxy::new(
                &self.conn,
                "org.freedesktop.NetworkManager",
                dev_path.as_str(),
                "org.freedesktop.NetworkManager.Device.Wireless",
            )
            .await?;
            let (active_ap_res, aps_res) = tokio::join!(
                wireless.get_property::<OwnedObjectPath>("ActiveAccessPoint"),
                wireless.call::<_, _, Vec<OwnedObjectPath>>("GetAllAccessPoints", &()),
            );
            let active_ap = active_ap_res.ok();
            let aps = aps_res.unwrap_or_default();

            let mut set = JoinSet::new();
            for ap_path in aps {
                let conn = self.conn.clone();
                let dev_str = dev_path.to_string();
                let active_ap_str = active_ap.as_ref().map(|a| a.to_string());
                set.spawn(async move {
                    let props_proxy = Proxy::new(
                        &conn,
                        "org.freedesktop.NetworkManager",
                        ap_path.as_str(),
                        "org.freedesktop.DBus.Properties",
                    )
                    .await
                    .ok()?;
                    let mut map = tokio::time::timeout(
                        Duration::from_millis(600),
                        props_proxy.call::<_, _, HashMap<String, OwnedVariant>>(
                            "GetAll",
                            &("org.freedesktop.NetworkManager.AccessPoint",),
                        ),
                    )
                    .await
                    .ok()?
                    .ok()?;

                    let raw_ssid: Vec<u8> = map
                        .remove("Ssid")
                        .and_then(|v| Vec::<u8>::try_from(v).ok())?;
                    let ssid = String::from_utf8_lossy(&raw_ssid).trim().to_string();
                    if ssid.is_empty() {
                        return None;
                    }
                    let signal_percent = map
                        .get("Strength")
                        .and_then(|v| u8::try_from(v).ok())
                        .unwrap_or(0);
                    let flags = map
                        .get("Flags")
                        .and_then(|v| u32::try_from(v).ok())
                        .unwrap_or(0);
                    let wpa_flags = map
                        .get("WpaFlags")
                        .and_then(|v| u32::try_from(v).ok())
                        .unwrap_or(0);
                    let rsn_flags = map
                        .get("RsnFlags")
                        .and_then(|v| u32::try_from(v).ok())
                        .unwrap_or(0);
                    let frequency_mhz = map
                        .get("Frequency")
                        .and_then(|v| u32::try_from(v).ok())
                        .unwrap_or(0);

                    let security = classify_nm_wifi_security(flags, wpa_flags, rsn_flags);
                    let is_active = active_ap_str.as_deref() == Some(ap_path.as_str());

                    Some(WifiAccessPoint {
                        ap_path: ap_path.to_string(),
                        device_path: dev_str,
                        ssid,
                        signal_percent,
                        security,
                        frequency_mhz,
                        active: is_active,
                    })
                });
            }

            while let Some(res) = set.join_next().await {
                let Ok(Some(candidate)) = res else {
                    continue;
                };
                let key = (candidate.ssid.clone(), candidate.security);
                match best_by_ssid.get(&key) {
                    Some(existing)
                        if existing.active
                            || (!candidate.active
                                && existing.signal_percent >= candidate.signal_percent) => {}
                    _ => {
                        best_by_ssid.insert(key, candidate);
                    }
                }
            }
        }

        let mut list: Vec<WifiAccessPoint> = best_by_ssid.into_values().collect();
        list.sort_by(|a, b| {
            b.active
                .cmp(&a.active)
                .then_with(|| b.signal_percent.cmp(&a.signal_percent))
                .then_with(|| a.ssid.cmp(&b.ssid))
        });
        Ok(list)
    }

    /// Connect to a Wi-Fi network by `ssid` (reusing an existing saved NetworkManager profile if found,
    /// or creating and activating a new profile when `password` or open network is requested).
    pub async fn connect_wifi(
        &self,
        ssid: &str,
        password: Option<&str>,
    ) -> Result<String, DbusServiceError> {
        let wifi_devs = self.wifi_device_paths().await?;
        let Some(dev_path) = wifi_devs.first() else {
            return Err(DbusServiceError::Rejected(
                "no Wi-Fi hardware adapter found".into(),
            ));
        };
        let nm = self.nm_proxy().await?;
        let root_obj = ObjectPath::try_from("/").expect("valid root ObjectPath");

        // 1. Check saved profiles first when no new password override was passed
        if password.is_none()
            && let Some(saved_conn) = self.find_saved_wifi_connection(ssid).await?
        {
            let active: OwnedObjectPath = nm
                .call(
                    "ActivateConnection",
                    &(&saved_conn, dev_path, &root_obj),
                )
                .await?;
            return Ok(active.to_string());
        }

        // 2. Build `a{sa{sv}}` connection settings dictionary for `AddAndActivateConnection`
        let mut settings: HashMap<&str, HashMap<&str, Variant<'_>>> = HashMap::new();

        let mut conn_sec = HashMap::new();
        conn_sec.insert("type", Variant::from("802-11-wireless"));
        conn_sec.insert("id", Variant::from(ssid));
        settings.insert("connection", conn_sec);

        let mut wifi_sec = HashMap::new();
        wifi_sec.insert("ssid", Variant::from(ssid.as_bytes().to_vec()));
        wifi_sec.insert("mode", Variant::from("infrastructure"));
        settings.insert("802-11-wireless", wifi_sec);

        if let Some(psk) = password.filter(|p| !p.is_empty()) {
            let mut sec = HashMap::new();
            sec.insert("key-mgmt", Variant::from("wpa-psk"));
            sec.insert("psk", Variant::from(psk));
            settings.insert("802-11-wireless-security", sec);
        }

        let (_conn_path, active_path): (OwnedObjectPath, OwnedObjectPath) = nm
            .call(
                "AddAndActivateConnection",
                &(settings, dev_path, &root_obj),
            )
            .await?;
        Ok(active_path.to_string())
    }

    async fn find_saved_wifi_connection(
        &self,
        target_ssid: &str,
    ) -> Result<Option<OwnedObjectPath>, DbusServiceError> {
        let settings_proxy = Proxy::new(
            &self.conn,
            "org.freedesktop.NetworkManager",
            "/org/freedesktop/NetworkManager/Settings",
            "org.freedesktop.NetworkManager.Settings",
        )
        .await?;
        let conns: Vec<OwnedObjectPath> = settings_proxy.call("ListConnections", &()).await?;
        for cpath in conns {
            let cproxy = Proxy::new(
                &self.conn,
                "org.freedesktop.NetworkManager",
                cpath.as_str(),
                "org.freedesktop.NetworkManager.Settings.Connection",
            )
            .await?;
            let Ok(map) = cproxy
                .call::<_, _, HashMap<String, HashMap<String, OwnedVariant>>>("GetSettings", &())
                .await
            else {
                continue;
            };
            if let Some(wifi) = map.get("802-11-wireless")
                && let Some(ssid_var) = wifi.get("ssid")
                && let Ok(bytes) = Vec::<u8>::try_from(ssid_var.clone())
                && String::from_utf8_lossy(&bytes) == target_ssid
            {
                return Ok(Some(cpath));
            }
        }
        Ok(None)
    }

    /// Disconnect active connections on all Wi-Fi adapters.
    pub async fn disconnect_wifi(&self) -> Result<(), DbusServiceError> {
        for dev_path in self.wifi_device_paths().await? {
            let dev_proxy = Proxy::new(
                &self.conn,
                "org.freedesktop.NetworkManager",
                dev_path.as_str(),
                "org.freedesktop.NetworkManager.Device",
            )
            .await?;
            let _: Result<(), _> = dev_proxy.call("Disconnect", &()).await;
        }
        Ok(())
    }

    /// Return names of active VPN / WireGuard / Tailscale tunnels.
    pub async fn vpn_connections(&self) -> Result<Vec<String>, DbusServiceError> {
        let nm = self.nm_proxy().await?;
        let active_paths: Vec<OwnedObjectPath> =
            nm.get_property("ActiveConnections").await.unwrap_or_default();
        let mut vpns = Vec::new();

        for apath in active_paths {
            let aproxy = Proxy::new(
                &self.conn,
                "org.freedesktop.NetworkManager",
                apath.as_str(),
                "org.freedesktop.NetworkManager.Connection.Active",
            )
            .await?;
            let ctype: String = aproxy.get_property("Type").await.unwrap_or_default();
            if matches!(ctype.as_str(), "vpn" | "wireguard" | "tun") {
                let id: String = aproxy
                    .get_property("Id")
                    .await
                    .unwrap_or_else(|_| ctype.clone());
                vpns.push(id);
            }
        }

        // Also detect kernel Tailscale interface (`tailscale0`) when managed outside NetworkManager.
        if !vpns.iter().any(|n| n.eq_ignore_ascii_case("tailscale0"))
            && let Ok(state) = tokio::fs::read_to_string("/sys/class/net/tailscale0/operstate").await
            && state.trim() != "down"
        {
            vpns.push("Tailscale".into());
        }

        Ok(vpns)
    }
}

pub fn classify_nm_wifi_security(flags: u32, wpa_flags: u32, rsn_flags: u32) -> WifiSecurity {
    // `NM_802_11_AP_SEC_KEY_MGMT_802_1X = 0x200`, `NM_802_11_AP_SEC_KEY_MGMT_SAE = 0x400`
    if (wpa_flags & 0x200) != 0 || (rsn_flags & 0x200) != 0 {
        WifiSecurity::Enterprise
    } else if (rsn_flags & 0x400) != 0 {
        WifiSecurity::Wpa3
    } else if rsn_flags != 0 || wpa_flags != 0 {
        WifiSecurity::Wpa2
    } else if (flags & 0x1) != 0 {
        WifiSecurity::Wep
    } else {
        WifiSecurity::Open
    }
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
        Ok(Self::new(Connection::system().await?))
    }

    /// Fetch adapter state + all paired/discovered devices + `org.bluez.Battery1` percentages
    /// in a single atomic `ObjectManager.GetManagedObjects` call.
    pub async fn snapshot(&self) -> Result<BluetoothSnapshot, DbusServiceError> {
        let om = Proxy::new(
            &self.conn,
            "org.bluez",
            "/",
            "org.freedesktop.DBus.ObjectManager",
        )
        .await?;
        let objects: ManagedObjectsMap = om.call("GetManagedObjects", &()).await?;

        let mut adapter: Option<BluetoothAdapterInfo> = None;
        let mut devices: Vec<BluetoothDeviceInfo> = Vec::new();

        for (path, ifaces) in &objects {
            if let Some(ad) = ifaces.get("org.bluez.Adapter1") {
                let candidate = BluetoothAdapterInfo {
                    object_path: path.to_string(),
                    address: ad.get("Address").and_then(variant_as_str).unwrap_or_default(),
                    alias: ad
                        .get("Alias")
                        .and_then(variant_as_str)
                        .unwrap_or_else(|| "hci0".into()),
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
                    .unwrap_or_default();
                let name = dev
                    .get("Alias")
                    .and_then(variant_as_str)
                    .or_else(|| dev.get("Name").and_then(variant_as_str))
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| address.clone());
                if name.is_empty() {
                    continue;
                }
                let icon = dev
                    .get("Icon")
                    .and_then(variant_as_str)
                    .unwrap_or_else(|| "network-bluetooth-symbolic".into());
                let paired = dev.get("Paired").and_then(variant_as_bool).unwrap_or(false);
                let trusted = dev.get("Trusted").and_then(variant_as_bool).unwrap_or(false);
                let connected = dev
                    .get("Connected")
                    .and_then(variant_as_bool)
                    .unwrap_or(false);
                let battery_percent = ifaces
                    .get("org.bluez.Battery1")
                    .and_then(|b| b.get("Percentage"))
                    .and_then(variant_as_u8);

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

        Ok(BluetoothSnapshot { adapter, devices })
    }

    async fn resolve_adapter_path(&self) -> Result<String, DbusServiceError> {
        if let Ok(snap) = self.snapshot().await
            && let Some(ad) = snap.adapter
        {
            return Ok(ad.object_path);
        }
        Ok("/org/bluez/hci0".into())
    }

    /// Power on/off `/org/bluez/hci0` (`org.bluez.Adapter1.Powered`).
    pub async fn set_powered(&self, powered: bool) -> Result<(), DbusServiceError> {
        let path = self.resolve_adapter_path().await?;
        let proxy = Proxy::new(&self.conn, "org.bluez", path.as_str(), "org.bluez.Adapter1").await?;
        proxy.set_property("Powered", powered).await?;
        Ok(())
    }

    /// Start or stop Bluetooth peripheral discovery on `/org/bluez/hci0`.
    pub async fn set_discovery(&self, active: bool) -> Result<(), DbusServiceError> {
        let path = self.resolve_adapter_path().await?;
        let proxy = Proxy::new(&self.conn, "org.bluez", path.as_str(), "org.bluez.Adapter1").await?;
        if active {
            proxy.call::<_, _, ()>("StartDiscovery", &()).await?;
        } else {
            let _: Result<(), _> = proxy.call("StopDiscovery", &()).await;
        }
        Ok(())
    }

    async fn resolve_device_path(&self, path_or_addr: &str) -> Result<String, DbusServiceError> {
        if path_or_addr.starts_with("/org/bluez/") {
            return Ok(path_or_addr.to_string());
        }
        let snap = self.snapshot().await?;
        snap.devices
            .into_iter()
            .find(|d| d.address.eq_ignore_ascii_case(path_or_addr))
            .map(|d| d.object_path)
            .ok_or_else(|| {
                DbusServiceError::Rejected(format!("Bluetooth device not found: {path_or_addr}"))
            })
    }

    async fn device_proxy(&self, path_or_addr: &str) -> Result<Proxy<'_>, DbusServiceError> {
        let obj_path = self.resolve_device_path(path_or_addr).await?;
        Ok(Proxy::new(&self.conn, "org.bluez", obj_path, "org.bluez.Device1").await?)
    }

    pub async fn connect_device(&self, path_or_addr: &str) -> Result<(), DbusServiceError> {
        let proxy = self.device_proxy(path_or_addr).await?;
        proxy.call::<_, _, ()>("Connect", &()).await?;
        Ok(())
    }

    pub async fn disconnect_device(&self, path_or_addr: &str) -> Result<(), DbusServiceError> {
        let proxy = self.device_proxy(path_or_addr).await?;
        proxy.call::<_, _, ()>("Disconnect", &()).await?;
        Ok(())
    }

    /// Initiate BlueZ pairing (`org.bluez.Device1.Pair`) for a device object path or MAC address.
    pub async fn pair_device(&self, object_path: &str) -> Result<(), DbusServiceError> {
        let proxy = self.device_proxy(object_path).await?;
        proxy.call::<_, _, ()>("Pair", &()).await?;
        Ok(())
    }

    /// Update `org.bluez.Device1.Trusted` for a Bluetooth peripheral.
    pub async fn set_device_trusted(
        &self,
        object_path: &str,
        trusted: bool,
    ) -> Result<(), DbusServiceError> {
        let proxy = self.device_proxy(object_path).await?;
        proxy.set_property("Trusted", trusted).await?;
        Ok(())
    }

    /// Remove/unpair a Bluetooth peripheral via `org.bluez.Adapter1.RemoveDevice`.
    pub async fn remove_device(&self, object_path: &str) -> Result<(), DbusServiceError> {
        let dev_path = self.resolve_device_path(object_path).await?;
        let adapter_path = dev_path
            .rsplit_once("/dev_")
            .map(|(prefix, _)| prefix.to_string())
            .filter(|p| p.starts_with("/org/bluez/"))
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
    }
}

// ============================================================================
// 3. PowerProfiles & 4-Stage PerfOrchestrator (`Eco`, `Balanced`, `Performance`, `Gaming`)
// ============================================================================

#[derive(Clone)]
pub struct PowerProfilesClient {
    conn: Connection,
}

impl PowerProfilesClient {
    pub fn new(conn: Connection) -> Self {
        Self { conn }
    }

    pub async fn connect_system() -> Result<Self, DbusServiceError> {
        Ok(Self::new(Connection::system().await?))
    }

    async fn ppd_proxy(&self) -> Result<Proxy<'_>, DbusServiceError> {
        // Primary freedesktop interface (`power-profiles-daemon >= 0.20`), fallback `net.hadess.PowerProfiles`.
        let primary = Proxy::new(
            &self.conn,
            "org.freedesktop.UPower.PowerProfiles",
            "/org/freedesktop/UPower/PowerProfiles",
            "org.freedesktop.UPower.PowerProfiles",
        )
        .await?;
        if primary.get_property::<String>("ActiveProfile").await.is_ok() {
            return Ok(primary);
        }
        Ok(Proxy::new(
            &self.conn,
            "net.hadess.PowerProfiles",
            "/net/hadess/PowerProfiles",
            "net.hadess.PowerProfiles",
        )
        .await?)
    }

    pub async fn active_profile(&self) -> Result<String, DbusServiceError> {
        let proxy = self.ppd_proxy().await?;
        Ok(proxy.get_property("ActiveProfile").await?)
    }

    pub async fn set_active_profile(&self, profile: &str) -> Result<(), DbusServiceError> {
        let proxy = self.ppd_proxy().await?;
        proxy.set_property("ActiveProfile", profile).await?;
        Ok(())
    }

    pub async fn available_profiles(&self) -> Result<Vec<String>, DbusServiceError> {
        let proxy = self.ppd_proxy().await?;
        let rows: Vec<HashMap<String, OwnedVariant>> = proxy.get_property("Profiles").await?;
        let mut names = Vec::with_capacity(rows.len());
        for row in rows {
            if let Some(p) = row.get("Profile").and_then(variant_as_str) {
                names.push(p);
            }
        }
        Ok(names)
    }
}

/// User policy preferences backing `PerfOrchestrator` (compatible with `performance.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PerfPolicyConfig {
    pub work_mode: PerfMode,
    pub auto_dynamic: bool,
    pub gaming_vrr: bool,
    pub gaming_low_latency_audio: bool,
    pub gaming_auto_dnd: bool,
    pub gaming_mute_wallpaper: bool,
    pub gaming_pause_wallpaper: bool,
    pub custom_game_app_ids: Vec<String>,
}

impl Default for PerfPolicyConfig {
    fn default() -> Self {
        Self {
            work_mode: PerfMode::Balanced,
            auto_dynamic: true,
            gaming_vrr: true,
            gaming_low_latency_audio: true,
            gaming_auto_dnd: true,
            gaming_mute_wallpaper: true,
            gaming_pause_wallpaper: true,
            custom_game_app_ids: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PerfTransitionOutcome {
    pub mode: PerfMode,
    pub auto_triggered: bool,
    pub ppd_profile: String,
    pub pipewire_force_quantum: Option<u32>,
    pub vrr_touched_outputs: Vec<String>,
    pub recommended_dnd: Option<bool>,
    pub pause_wallpaper: bool,
    pub mute_wallpaper: bool,
}

/// Match whether a focused Niri window is a game eligible for Auto-Gaming mode.
/// Explicitly excludes `steam_app_431960` (Wallpaper Engine) so desktop wallpapers never trigger Gaming mode!
pub fn matches_gaming_window(window: &NiriWindow, custom_app_ids: &[String]) -> bool {
    let app_id = window.app_id.as_deref().unwrap_or("").trim();
    let title = window.title.as_deref().unwrap_or("").trim();
    if app_id.is_empty() && title.is_empty() {
        return false;
    }

    let app_lower = app_id.to_ascii_lowercase();
    // Never classify Wallpaper Engine (`steam_app_431960` / `linux-wallpaperengine`),
    // native `niridesk-wallpaperd`, `mpvpaper`, or Steam client UI as an active game!
    if app_lower == "steam"
        || app_lower == "steam_app_431960"
        || app_lower.contains("wallpaperengine")
        || app_lower.contains("niridesk-wallpaperd")
        || app_lower == "niridesk-wallpaper"
        || app_lower.contains("mpvpaper")
    {
        return false;
    }

    if custom_app_ids
        .iter()
        .any(|rule| !rule.is_empty() && app_lower.contains(&rule.to_ascii_lowercase()))
    {
        return true;
    }

    if app_lower.starts_with("steam_app_")
        || app_lower.starts_with("steam_proton")
        || app_lower == "gamescope"
        || app_lower == "cs2"
        || app_lower == "dota2"
        || app_lower.starts_with("minecraft")
        || app_lower.contains("prismlauncher")
        || app_lower.contains("azurpromilia")
        || app_lower.contains("ntegame")
        || app_lower.contains("client-win64-shipping")
        || app_lower.contains("starrail")
        || app_lower.contains("genshinimpact")
        || app_lower.contains("zenlesszonezero")
        || app_lower.ends_with(".exe")
    {
        return true;
    }

    title.contains("蓝色星原") || title.contains("异环") || title.contains("鸣潮")
}

/// 4-stage `PerfMode` orchestrator coordinating `power-profiles-daemon`, Niri VRR,
/// PipeWire `clock.force-quantum`, and Auto-Gaming window focus transitions.
pub struct PerfOrchestrator {
    ppd: Option<PowerProfilesClient>,
    niri: Option<NiriClient>,
    audio: AudioController,
    current_mode: PerfMode,
    auto_game_active: bool,
    gaming_dnd_activated: bool,
    pre_gaming_vrr: HashMap<String, bool>,
    pub policy: PerfPolicyConfig,
}

impl PerfOrchestrator {
    pub fn new(
        ppd: Option<PowerProfilesClient>,
        niri: Option<NiriClient>,
        audio: AudioController,
        policy: PerfPolicyConfig,
    ) -> Self {
        let initial_mode = policy.work_mode;
        Self {
            ppd,
            niri,
            audio,
            current_mode: initial_mode,
            auto_game_active: false,
            gaming_dnd_activated: false,
            pre_gaming_vrr: HashMap::new(),
            policy,
        }
    }

    pub fn current_mode(&self) -> PerfMode {
        self.current_mode
    }

    pub fn is_auto_enabled(&self) -> bool {
        self.policy.auto_dynamic
    }

    pub fn set_auto_enabled(&mut self, enabled: bool) {
        self.policy.auto_dynamic = enabled;
        if !enabled {
            self.auto_game_active = false;
        }
    }

    /// Explicitly apply one of the 4 stages (`Eco`, `Balanced`, `Performance`, `Gaming`).
    pub async fn apply_mode(
        &mut self,
        mode: PerfMode,
        auto_triggered: bool,
    ) -> PerfTransitionOutcome {
        self.current_mode = mode;
        if !auto_triggered && mode != PerfMode::Gaming {
            self.policy.work_mode = mode;
        }
        self.auto_game_active = auto_triggered && mode == PerfMode::Gaming;

        // 1. PPD (`power-saver` / `balanced` / `performance`)
        let ppd_profile = mode.ppd_profile().to_string();
        if let Some(ref ppd) = self.ppd
            && let Err(err) = ppd.set_active_profile(&ppd_profile).await
        {
            tracing::debug!(?err, ppd_profile, "failed to set PPD profile");
        }

        // 2. PipeWire quantum (`pw-metadata -n settings 0 clock.force-quantum`)
        let force_quantum = match mode {
            PerfMode::Gaming if self.policy.gaming_low_latency_audio => {
                Some(mode.pipewire_quantum())
            }
            PerfMode::Performance => Some(mode.pipewire_quantum()),
            PerfMode::Eco | PerfMode::Balanced | PerfMode::Gaming => None,
        };
        let _ = self.audio.set_pipewire_force_quantum(force_quantum).await;

        // 3. Niri VRR on VRR-capable outputs (use on-demand mode so per-window
        // `variable-refresh-rate false` rules are respected instead of forcing global VRR)
        let mut vrr_touched_outputs = Vec::new();
        if let Some(ref niri) = self.niri
            && let Ok(outputs) = niri.outputs().await
        {
            if mode == PerfMode::Gaming && self.policy.gaming_vrr {
                for (name, out) in outputs {
                    if !out.vrr_supported {
                        continue;
                    }
                    self.pre_gaming_vrr
                        .entry(name.clone())
                        .or_insert(out.vrr_enabled);
                    if niri.set_output_vrr(&name, true, true).await.is_ok() {
                        vrr_touched_outputs.push(name);
                    }
                }
            } else if !self.pre_gaming_vrr.is_empty() {
                let saved = std::mem::take(&mut self.pre_gaming_vrr);
                for (name, prev_en) in saved {
                    if outputs.get(&name).is_some_and(|o| o.vrr_supported)
                        && niri
                            .set_output_vrr(&name, prev_en, prev_en)
                            .await
                            .is_ok()
                    {
                        vrr_touched_outputs.push(name);
                    }
                }
            }
        }

        let in_gaming = mode == PerfMode::Gaming;
        let recommended_dnd = if in_gaming && self.policy.gaming_auto_dnd {
            self.gaming_dnd_activated = true;
            Some(true)
        } else if !in_gaming
            && (self.gaming_dnd_activated || (auto_triggered && self.policy.gaming_auto_dnd))
        {
            self.gaming_dnd_activated = false;
            Some(false)
        } else {
            None
        };

        PerfTransitionOutcome {
            mode,
            auto_triggered,
            ppd_profile,
            pipewire_force_quantum: force_quantum,
            vrr_touched_outputs,
            recommended_dnd,
            pause_wallpaper: in_gaming && self.policy.gaming_pause_wallpaper,
            mute_wallpaper: in_gaming && self.policy.gaming_mute_wallpaper,
        }
    }

    /// Evaluate a newly focused Niri window; when `auto_dynamic` is active, automatically
    /// elevates to `PerfMode::Gaming` on game focus and restores `policy.work_mode` on exit.
    pub async fn on_focused_window_changed(
        &mut self,
        focused: Option<&NiriWindow>,
    ) -> Option<PerfTransitionOutcome> {
        if !self.policy.auto_dynamic {
            self.auto_game_active = false;
            return None;
        }
        let is_game =
            focused.is_some_and(|w| matches_gaming_window(w, &self.policy.custom_game_app_ids));
        if is_game && self.current_mode != PerfMode::Gaming {
            return Some(self.apply_mode(PerfMode::Gaming, true).await);
        }
        if !is_game && self.auto_game_active {
            let restore = self.policy.work_mode;
            return Some(self.apply_mode(restore, true).await);
        }
        None
    }
}

// ============================================================================
// 4. MPRIS Media Controller (`org.mpris.MediaPlayer2`, Session Bus)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MprisPlaybackStatus {
    Playing,
    Paused,
    Stopped,
}

impl MprisPlaybackStatus {
    fn from_dbus(s: &str) -> Self {
        match s {
            "Playing" => Self::Playing,
            "Paused" => Self::Paused,
            _ => Self::Stopped,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MprisTrackInfo {
    pub bus_name: String,
    pub player_identity: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub art_url: Option<String>,
    pub status: MprisPlaybackStatus,
    pub position_us: i64,
    pub length_us: Option<i64>,
}

#[derive(Clone)]
pub struct MprisController {
    conn: Connection,
}

impl MprisController {
    pub fn new(conn: Connection) -> Self {
        Self { conn }
    }

    pub async fn connect_session() -> Result<Self, DbusServiceError> {
        Ok(Self::new(Connection::session().await?))
    }

    pub async fn list_player_bus_names(&self) -> Result<Vec<String>, DbusServiceError> {
        let dbus = zbus::fdo::DBusProxy::new(&self.conn).await?;
        let names = dbus.list_names().await?;
        let mut players: Vec<String> = names
            .into_iter()
            .map(|n| n.to_string())
            .filter(|n| {
                n.starts_with("org.mpris.MediaPlayer2.") && !is_excluded_mpris_bus_name(n)
            })
            .collect();
        players.sort();
        Ok(players)
    }

    pub async fn list_tracks(&self) -> Result<Vec<MprisTrackInfo>, DbusServiceError> {
        let names = self.list_player_bus_names().await?;
        let mut tracks = Vec::new();

        for bus_name in names {
            let Ok(root_proxy) = Proxy::new(
                &self.conn,
                bus_name.as_str(),
                "/org/mpris/MediaPlayer2",
                "org.mpris.MediaPlayer2",
            )
            .await
            else {
                continue;
            };
            let Ok(player_proxy) = Proxy::new(
                &self.conn,
                bus_name.as_str(),
                "/org/mpris/MediaPlayer2",
                "org.mpris.MediaPlayer2.Player",
            )
            .await
            else {
                continue;
            };

            let player_identity = root_proxy
                .get_property::<String>("Identity")
                .await
                .unwrap_or_else(|_| {
                    bus_name
                        .trim_start_matches("org.mpris.MediaPlayer2.")
                        .to_string()
                });
            if is_excluded_mpris_bus_name(&player_identity) {
                continue;
            }
            let status_raw = player_proxy
                .get_property::<String>("PlaybackStatus")
                .await
                .unwrap_or_else(|_| "Stopped".into());
            let status = MprisPlaybackStatus::from_dbus(&status_raw);
            let position_us = player_proxy.get_property::<i64>("Position").await.unwrap_or(0);
            let meta: HashMap<String, OwnedVariant> = player_proxy
                .get_property("Metadata")
                .await
                .unwrap_or_default();

            let title = meta
                .get("xesam:title")
                .and_then(variant_as_str)
                .unwrap_or_default();
            let artist = extract_mpris_artist(meta.get("xesam:artist"));
            let album = meta
                .get("xesam:album")
                .and_then(variant_as_str)
                .unwrap_or_default();
            let art_url = meta
                .get("mpris:artUrl")
                .and_then(variant_as_str)
                .filter(|s| !s.is_empty());
            let length_us = meta.get("mpris:length").and_then(variant_as_i64);

            tracks.push(MprisTrackInfo {
                bus_name,
                player_identity,
                title,
                artist,
                album,
                art_url,
                status,
                position_us,
                length_us,
            });
        }

        // Prioritize `Playing` over `Paused` over `Stopped`
        tracks.sort_by_key(|t| match t.status {
            MprisPlaybackStatus::Playing => 0_u8,
            MprisPlaybackStatus::Paused => 1,
            MprisPlaybackStatus::Stopped => 2,
        });
        Ok(tracks)
    }

    /// Return the primary eligible MPRIS media player track (`Playing` > `Paused` > `Stopped`),
    /// retaining paused or finished tracks so users can resume or skip previous/next.
    pub async fn active_track(&self) -> Result<Option<MprisTrackInfo>, DbusServiceError> {
        let tracks = self.list_tracks().await?;
        Ok(select_mpris_track(&tracks, None).cloned())
    }

    /// Return the preferred MPRIS track when `preferred_bus` is still present, falling back
    /// cleanly to the primary active track if that player exited or is excluded.
    pub async fn active_track_for_bus(
        &self,
        preferred_bus: Option<&str>,
    ) -> Result<Option<MprisTrackInfo>, DbusServiceError> {
        let tracks = self.list_tracks().await?;
        Ok(select_mpris_track(&tracks, preferred_bus).cloned())
    }

    /// Seek an MPRIS player to an absolute playback timestamp in microseconds using
    /// `org.mpris.MediaPlayer2.Player.SetPosition` (with automatic `Seek` fallback when
    /// `mpris:trackid` is unavailable, `NoTrack`, or rejected by the player).
    pub async fn set_position(
        &self,
        target_bus: Option<&str>,
        target_position_us: i64,
    ) -> Result<(), DbusServiceError> {
        let tracks = self.list_tracks().await?;
        let track = select_mpris_track(&tracks, target_bus)
            .cloned()
            .ok_or_else(|| DbusServiceError::Rejected("no active MPRIS media player".into()))?;
        let clamped_us = clamp_mpris_seek_position_us(target_position_us, track.length_us);

        let player_proxy = Proxy::new(
            &self.conn,
            track.bus_name.as_str(),
            "/org/mpris/MediaPlayer2",
            "org.mpris.MediaPlayer2.Player",
        )
        .await?;

        let meta: HashMap<String, OwnedVariant> = player_proxy
            .get_property("Metadata")
            .await
            .unwrap_or_default();
        let track_id_opt = meta
            .get("mpris:trackid")
            .and_then(|v| {
                OwnedObjectPath::try_from(v.clone())
                    .ok()
                    .map(|p| p.to_string())
                    .or_else(|| variant_as_str(v))
            })
            .filter(|id| !id.is_empty() && !id.ends_with("/NoTrack"));

        if let Some(track_id_str) = track_id_opt
            && let Ok(track_obj) = ObjectPath::try_from(track_id_str.as_str())
            && player_proxy
                .call::<_, _, ()>("SetPosition", &(track_obj, clamped_us))
                .await
                .is_ok()
        {
            return Ok(());
        }

        let offset_us = clamped_us.saturating_sub(track.position_us.max(0));
        player_proxy.call::<_, _, ()>("Seek", &(offset_us,)).await?;
        Ok(())
    }

    /// Seek an MPRIS player relatively by `offset_us` microseconds (`org.mpris.MediaPlayer2.Player.Seek`),
    /// automatically falling back to clamped `SetPosition` for players that reject relative `Seek`.
    pub async fn seek_relative(
        &self,
        target_bus: Option<&str>,
        offset_us: i64,
    ) -> Result<(), DbusServiceError> {
        let tracks = self.list_tracks().await?;
        let track = select_mpris_track(&tracks, target_bus)
            .cloned()
            .ok_or_else(|| DbusServiceError::Rejected("no active MPRIS media player".into()))?;
        let player_proxy = Proxy::new(
            &self.conn,
            track.bus_name.as_str(),
            "/org/mpris/MediaPlayer2",
            "org.mpris.MediaPlayer2.Player",
        )
        .await?;
        if player_proxy.call::<_, _, ()>("Seek", &(offset_us,)).await.is_ok() {
            return Ok(());
        }
        // Fallback for players whose `Seek` is unsupported or errors at track bounds:
        // compute clamped target timestamp and issue `SetPosition`.
        let clamped_us = clamp_mpris_seek_position_us(
            track.position_us.max(0).saturating_add(offset_us),
            track.length_us,
        );
        let meta: HashMap<String, OwnedVariant> = player_proxy
            .get_property("Metadata")
            .await
            .unwrap_or_default();
        if let Some(track_id_str) = meta
            .get("mpris:trackid")
            .and_then(|v| {
                OwnedObjectPath::try_from(v.clone())
                    .ok()
                    .map(|p| p.to_string())
                    .or_else(|| variant_as_str(v))
            })
            .filter(|id| !id.is_empty() && !id.ends_with("/NoTrack"))
            && let Ok(track_obj) = ObjectPath::try_from(track_id_str.as_str())
        {
            player_proxy
                .call::<_, _, ()>("SetPosition", &(track_obj, clamped_us))
                .await?;
            return Ok(());
        }
        Err(DbusServiceError::Rejected(format!(
            "player '{}' rejected Seek({offset_us}) and exposed no usable mpris:trackid",
            track.player_identity
        )))
    }

    /// Subscribe to real-time MPRIS player `PropertiesChanged`, `Seeked`, and `NameOwnerChanged`
    /// signals on the session bus, emitting coalesced `active_track()` updates with zero polling.
    pub async fn subscribe_active_track(
        &self,
    ) -> Result<(mpsc::Receiver<Option<MprisTrackInfo>>, tokio::task::JoinHandle<()>), DbusServiceError>
    {
        // Use a dedicated session connection for `AddMatch` signal streaming so MPRIS
        // `PropertiesChanged` rules never compete with method calls on the shared client bus.
        let sig_conn = Connection::session().await?;
        if let Ok(dbus_proxy) = Proxy::new(
            &sig_conn,
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
        )
        .await
        {
            for rule in [
                "type='signal',interface='org.freedesktop.DBus.Properties',member='PropertiesChanged',path='/org/mpris/MediaPlayer2'",
                "type='signal',interface='org.mpris.MediaPlayer2.Player',member='Seeked',path='/org/mpris/MediaPlayer2'",
                "type='signal',interface='org.freedesktop.DBus',member='NameOwnerChanged',arg0namespace='org.mpris.MediaPlayer2'",
            ] {
                let _ = dbus_proxy.call::<_, _, ()>("AddMatch", &(rule,)).await;
            }
        }

        let (tx, rx) = mpsc::channel(16);
        let controller = self.clone();
        let handle = tokio::spawn(async move {
            let mut stream = zbus::MessageStream::from(&sig_conn);
            while let Some(msg_res) = next_stream_item(&mut stream).await {
                let Ok(msg) = msg_res else {
                    continue;
                };
                if msg.message_type() != zbus::message::Type::Signal {
                    continue;
                }
                let header = msg.header();
                let iface = header.interface().map(|i| i.as_str()).unwrap_or("");
                let member = header.member().map(|m| m.as_str()).unwrap_or("");
                let relevant = (iface == "org.freedesktop.DBus.Properties"
                    && member == "PropertiesChanged"
                    && header
                        .path()
                        .is_some_and(|p| p.as_str() == "/org/mpris/MediaPlayer2"))
                    || (iface == "org.mpris.MediaPlayer2.Player"
                        && member == "Seeked"
                        && header
                            .path()
                            .is_some_and(|p| p.as_str() == "/org/mpris/MediaPlayer2"))
                    || (iface == "org.freedesktop.DBus" && member == "NameOwnerChanged");
                if !relevant {
                    continue;
                }
                // Coalesce burst Metadata + PlaybackStatus updates from players switching tracks.
                tokio::time::sleep(Duration::from_millis(60)).await;
                let track = controller.active_track().await.ok().flatten();
                if tx.send(track).await.is_err() {
                    break;
                }
            }
        });
        Ok((rx, handle))
    }

    /// Dispatch `PlayPause`, `Next`, `Previous`, or `Stop` to `target_bus` (or the active player).
    pub async fn dispatch(
        &self,
        command: MediaCommand,
        target_bus: Option<&str>,
    ) -> Result<(), DbusServiceError> {
        let resolved_bus = match target_bus {
            Some(b) => b.to_string(),
            None => self
                .active_track()
                .await?
                .map(|t| t.bus_name)
                .ok_or_else(|| DbusServiceError::Rejected("no active MPRIS media player".into()))?,
        };

        let player_proxy = Proxy::new(
            &self.conn,
            resolved_bus.as_str(),
            "/org/mpris/MediaPlayer2",
            "org.mpris.MediaPlayer2.Player",
        )
        .await?;

        let method = match command {
            MediaCommand::PlayPause => "PlayPause",
            MediaCommand::Next => "Next",
            MediaCommand::Previous => "Previous",
            MediaCommand::Stop => "Stop",
        };
        player_proxy.call::<_, _, ()>(method, &()).await?;
        Ok(())
    }
}

/// Return `true` when an MPRIS D-Bus name or player identity belongs to a desktop wallpaper
/// renderer (`niridesk-wallpaperd`, `mpvpaper`, `linux-wallpaperengine`) rather than a media app.
pub fn is_excluded_mpris_bus_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("mpvpaper")
        || lower.contains("niridesk-wallpaperd")
        || lower.contains("wallpaperd")
        || lower.contains("wallpaperengine")
}

/// Clamp an MPRIS seek position in microseconds to `[0, length_us]` (or `>= 0` when duration is unknown).
pub fn clamp_mpris_seek_position_us(target_us: i64, length_us: Option<i64>) -> i64 {
    let non_neg = target_us.max(0);
    match length_us {
        Some(len) if len > 0 => non_neg.min(len),
        _ => non_neg,
    }
}

/// Select the preferred MPRIS track by `bus_name`, ignoring excluded wallpaper renderers and
/// gracefully falling back to the first `Playing`/`Paused`/titled track when unavailable.
pub fn select_mpris_track<'a>(
    tracks: &'a [MprisTrackInfo],
    preferred_bus: Option<&str>,
) -> Option<&'a MprisTrackInfo> {
    if let Some(bus) = preferred_bus.filter(|b| !b.is_empty() && !is_excluded_mpris_bus_name(b))
        && let Some(found) = tracks
            .iter()
            .find(|t| t.bus_name == bus && !is_excluded_mpris_bus_name(&t.player_identity))
    {
        return Some(found);
    }
    tracks
        .iter()
        .filter(|t| {
            !is_excluded_mpris_bus_name(&t.bus_name)
                && !is_excluded_mpris_bus_name(&t.player_identity)
        })
        .find(|t| t.status != MprisPlaybackStatus::Stopped || !t.title.is_empty())
        .or_else(|| {
            tracks.iter().find(|t| {
                !is_excluded_mpris_bus_name(&t.bus_name)
                    && !is_excluded_mpris_bus_name(&t.player_identity)
            })
        })
}

/// Step forward/backward across eligible MPRIS player bus names, wrapping around cleanly.
pub fn cycle_mpris_player_bus(
    tracks: &[MprisTrackInfo],
    current_bus: Option<&str>,
    step: isize,
) -> Option<String> {
    let eligible: Vec<&MprisTrackInfo> = tracks
        .iter()
        .filter(|t| {
            !is_excluded_mpris_bus_name(&t.bus_name)
                && !is_excluded_mpris_bus_name(&t.player_identity)
        })
        .collect();
    if eligible.is_empty() {
        return None;
    }
    let idx = current_bus
        .and_then(|bus| eligible.iter().position(|t| t.bus_name == bus))
        .unwrap_or(0);
    let next = (idx as isize + step).rem_euclid(eligible.len() as isize) as usize;
    Some(eligible[next].bus_name.clone())
}

fn extract_mpris_artist(val: Option<&OwnedVariant>) -> String {
    let Some(v) = val else {
        return String::new();
    };
    if let Ok(list) = Vec::<String>::try_from(v.clone()) {
        return list
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(", ");
    }
    variant_as_str(v).unwrap_or_default()
}

// ============================================================================
// 5. LogindManager (`org.freedesktop.login1.Manager`, System Bus)
// ============================================================================

/// RAII file-descriptor guard holding a `systemd-logind` inhibitor lock (`idle:sleep` or `sleep`).
/// Dropping `InhibitGuard` closes the underlying Unix FD and immediately releases the inhibitor.
#[derive(Debug)]
pub struct InhibitGuard {
    _fd: OwnedFd,
    what: String,
}

impl InhibitGuard {
    pub fn what(&self) -> &str {
        &self.what
    }
}

#[derive(Clone)]
pub struct LogindManager {
    conn: Connection,
}

impl LogindManager {
    pub fn new(conn: Connection) -> Self {
        Self { conn }
    }

    pub async fn connect_system() -> Result<Self, DbusServiceError> {
        Ok(Self::new(Connection::system().await?))
    }

    async fn manager_proxy(&self) -> Result<Proxy<'_>, DbusServiceError> {
        Ok(Proxy::new(
            &self.conn,
            "org.freedesktop.login1",
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
        )
        .await?)
    }

    /// Acquire a `block` inhibitor on `"idle:sleep"` (Stay-Awake / Caffeine mode).
    pub async fn inhibit_idle_sleep(
        &self,
        who: &str,
        why: &str,
    ) -> Result<InhibitGuard, DbusServiceError> {
        self.inhibit_raw("idle:sleep", who, why, "block").await
    }

    /// Acquire a `delay` inhibitor on `"sleep"` so `niridesk-shell` can lock the screen before suspend.
    pub async fn inhibit_sleep_delay(
        &self,
        who: &str,
        why: &str,
    ) -> Result<InhibitGuard, DbusServiceError> {
        self.inhibit_raw("sleep", who, why, "delay").await
    }

    pub async fn inhibit_raw(
        &self,
        what: &str,
        who: &str,
        why: &str,
        mode: &str,
    ) -> Result<InhibitGuard, DbusServiceError> {
        let proxy = self.manager_proxy().await?;
        let fd: OwnedFd = proxy.call("Inhibit", &(what, who, why, mode)).await?;
        Ok(InhibitGuard {
            _fd: fd,
            what: what.to_string(),
        })
    }

    /// Subscribe to `org.freedesktop.login1.Manager.PrepareForSleep(bool)` signals
    /// (`true` right before system sleep, `false` upon resume).
    pub async fn subscribe_prepare_for_sleep(
        &self,
    ) -> Result<(mpsc::Receiver<bool>, tokio::task::JoinHandle<()>), DbusServiceError> {
        let proxy = Proxy::new_owned(
            self.conn.clone(),
            "org.freedesktop.login1",
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
        )
        .await?;
        let mut sig_stream = proxy.receive_signal("PrepareForSleep").await?;
        let (tx, rx) = mpsc::channel(16);

        let handle = tokio::spawn(async move {
            while let Some(msg) = next_stream_item(&mut sig_stream).await {
                if let Ok(going_to_sleep) = msg.body().deserialize::<bool>()
                    && tx.send(going_to_sleep).await.is_err()
                {
                    break;
                }
            }
        });

        Ok((rx, handle))
    }

    pub async fn suspend(&self) -> Result<(), DbusServiceError> {
        let proxy = self.manager_proxy().await?;
        proxy.call::<_, _, ()>("Suspend", &(true,)).await?;
        Ok(())
    }

    pub async fn reboot(&self) -> Result<(), DbusServiceError> {
        let proxy = self.manager_proxy().await?;
        proxy.call::<_, _, ()>("Reboot", &(true,)).await?;
        Ok(())
    }

    pub async fn power_off(&self) -> Result<(), DbusServiceError> {
        let proxy = self.manager_proxy().await?;
        proxy.call::<_, _, ()>("PowerOff", &(true,)).await?;
        Ok(())
    }

    /// Resolve current logind session object path (via `$XDG_SESSION_ID` or `GetSessionByPID`).
    pub async fn current_session_path(&self) -> Result<OwnedObjectPath, DbusServiceError> {
        let proxy = self.manager_proxy().await?;
        if let Ok(sid) = env::var("XDG_SESSION_ID")
            && !sid.trim().is_empty()
            && let Ok(path) = proxy.call::<_, _, OwnedObjectPath>("GetSession", &(sid.as_str(),)).await
        {
            return Ok(path);
        }
        Ok(proxy
            .call("GetSessionByPID", &(std::process::id(),))
            .await?)
    }

    pub async fn terminate_current_session(&self) -> Result<(), DbusServiceError> {
        let proxy = self.manager_proxy().await?;
        if let Ok(sid) = env::var("XDG_SESSION_ID")
            && !sid.trim().is_empty()
        {
            proxy
                .call::<_, _, ()>("TerminateSession", &(sid.as_str(),))
                .await?;
            return Ok(());
        }
        let session_path = self.current_session_path().await?;
        let session_proxy = Proxy::new(
            &self.conn,
            "org.freedesktop.login1",
            session_path.as_str(),
            "org.freedesktop.login1.Session",
        )
        .await?;
        session_proxy.call::<_, _, ()>("Terminate", &()).await?;
        Ok(())
    }

    pub async fn set_locked_hint(&self, locked: bool) -> Result<(), DbusServiceError> {
        let session_path = self.current_session_path().await?;
        let session_proxy = Proxy::new(
            &self.conn,
            "org.freedesktop.login1",
            session_path.as_str(),
            "org.freedesktop.login1.Session",
        )
        .await?;
        session_proxy
            .call::<_, _, ()>("SetLockedHint", &(locked,))
            .await?;
        Ok(())
    }
}

// ============================================================================
// 6. PolkitAgent (`org.freedesktop.PolicyKit1.Authority` + `AuthenticationAgent`)
// ============================================================================

pub const POLKIT_AGENT_OBJECT_PATH: &str = "/org/niridesk/PolicyKit1/AuthenticationAgent";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolkitAuthPrompt {
    pub action_id: String,
    pub message: String,
    pub icon_name: String,
    pub details: HashMap<String, String>,
    pub cookie: String,
    pub candidate_users: Vec<String>,
    pub default_user: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PolkitAgentEvent {
    BeginAuthentication(PolkitAuthPrompt),
    CancelAuthentication { cookie: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolkitHelperOutcome {
    pub authorized: bool,
    pub info_messages: Vec<String>,
    pub error_messages: Vec<String>,
}

/// Standard Polkit agent D-Bus error codes returned to `polkitd` from `BeginAuthentication`.
#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop.PolicyKit1.Error")]
enum PolkitAgentDbusError {
    Cancelled(String),
    Failed(String),
}

type PendingPolkitMap =
    Arc<tokio::sync::Mutex<HashMap<String, tokio::sync::oneshot::Sender<Result<(), PolkitAgentDbusError>>>>>;

/// D-Bus server interface exported at `/org/niridesk/PolicyKit1/AuthenticationAgent`.
struct PolkitAgentDbusObject {
    event_tx: mpsc::Sender<PolkitAgentEvent>,
    pending: PendingPolkitMap,
}

#[zbus::interface(name = "org.freedesktop.PolicyKit1.AuthenticationAgent")]
impl PolkitAgentDbusObject {
    async fn begin_authentication(
        &self,
        action_id: String,
        message: String,
        icon_name: String,
        details: HashMap<String, String>,
        cookie: String,
        identities: Vec<(String, HashMap<String, OwnedVariant>)>,
    ) -> Result<(), PolkitAgentDbusError> {
        let candidate_users = extract_polkit_usernames(&identities);
        let current_user = crate::pam::current_username().unwrap_or_default();
        let default_user = candidate_users
            .iter()
            .find(|u| **u == current_user)
            .cloned()
            .or_else(|| candidate_users.first().cloned())
            .unwrap_or(current_user);

        type PolkitPendingMap = Arc<
            tokio::sync::Mutex<
                HashMap<String, tokio::sync::oneshot::Sender<Result<(), PolkitAgentDbusError>>>,
            >,
        >;
        struct PendingCookieGuard {
            pending: PolkitPendingMap,
            cookie: String,
            armed: bool,
        }
        impl Drop for PendingCookieGuard {
            fn drop(&mut self) {
                if !self.armed {
                    return;
                }
                if let Ok(mut map) = self.pending.try_lock() {
                    map.remove(&self.cookie);
                } else if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    let pending = Arc::clone(&self.pending);
                    let cookie = std::mem::take(&mut self.cookie);
                    handle.spawn(async move {
                        pending.lock().await.remove(&cookie);
                    });
                }
            }
        }

        let (done_tx, done_rx) = tokio::sync::oneshot::channel();
        {
            let mut map = self.pending.lock().await;
            if let Some(prev) = map.insert(cookie.clone(), done_tx) {
                let _ = prev.send(Err(PolkitAgentDbusError::Cancelled(
                    "replaced by newer authentication request".into(),
                )));
            }
        }
        let mut guard = PendingCookieGuard {
            pending: Arc::clone(&self.pending),
            cookie: cookie.clone(),
            armed: true,
        };

        let prompt = PolkitAuthPrompt {
            action_id,
            message,
            icon_name,
            details,
            cookie: cookie.clone(),
            candidate_users,
            default_user,
        };

        if self
            .event_tx
            .send(PolkitAgentEvent::BeginAuthentication(prompt))
            .await
            .is_err()
        {
            self.pending.lock().await.remove(&cookie);
            guard.armed = false;
            return Err(PolkitAgentDbusError::Failed(
                "Polkit UI channel closed".into(),
            ));
        }

        // Per Polkit AuthenticationAgent spec, `BeginAuthentication` MUST stay pending until
        // `polkit-agent-helper-1` completes authorization OR the user/daemon cancels the cookie.
        let outcome = match done_rx.await {
            Ok(res) => res,
            Err(_) => Err(PolkitAgentDbusError::Cancelled(
                "authentication dialog dismissed".into(),
            )),
        };
        self.pending.lock().await.remove(&cookie);
        guard.armed = false;
        outcome
    }

    async fn cancel_authentication(&self, cookie: String) -> zbus::fdo::Result<()> {
        if let Some(tx) = self.pending.lock().await.remove(&cookie) {
            let _ = tx.send(Err(PolkitAgentDbusError::Cancelled(
                "cancelled by authority".into(),
            )));
        }
        let _ = self
            .event_tx
            .send(PolkitAgentEvent::CancelAuthentication { cookie })
            .await;
        Ok(())
    }
}

/// Extract UNIX usernames from Polkit `a(sa{sv})` identity tuples (`unix-user` -> `uid`).
pub fn extract_polkit_usernames(
    identities: &[(String, HashMap<String, OwnedVariant>)],
) -> Vec<String> {
    let mut users = Vec::new();
    for (kind, props) in identities {
        if kind == "unix-user" {
            if let Some(uid) = props.get("uid").and_then(variant_as_u32)
                && let Some(name) = username_from_uid(uid)
                && !users.contains(&name)
            {
                users.push(name);
            } else if let Some(name) = props.get("name").and_then(variant_as_str)
                && !users.contains(&name)
            {
                users.push(name);
            }
        }
    }
    users
}

fn username_from_uid(uid: u32) -> Option<String> {
    let mut pwd = libc::passwd {
        pw_name: std::ptr::null_mut(),
        pw_passwd: std::ptr::null_mut(),
        pw_uid: 0,
        pw_gid: 0,
        pw_gecos: std::ptr::null_mut(),
        pw_dir: std::ptr::null_mut(),
        pw_shell: std::ptr::null_mut(),
    };
    let mut result: *mut libc::passwd = std::ptr::null_mut();
    let mut buf = vec![0_u8; 4096];
    // SAFETY: `pwd`, `buf`, and `result` are valid writable buffers owned by this frame.
    let rc = unsafe {
        libc::getpwuid_r(
            uid,
            &raw mut pwd,
            buf.as_mut_ptr().cast::<std::ffi::c_char>(),
            buf.len(),
            &raw mut result,
        )
    };
    if rc == 0 && !result.is_null() && !pwd.pw_name.is_null() {
        // SAFETY: `pwd.pw_name` points to a NUL-terminated string inside `buf`.
        let name = unsafe { std::ffi::CStr::from_ptr(pwd.pw_name) }
            .to_string_lossy()
            .into_owned();
        if !name.is_empty() {
            return Some(name);
        }
    }
    None
}

enum PolkitSubject {
    Session(String),
    UnixProcess { pid: u32, start_time: u64 },
}

/// Active Polkit authentication agent registration handle on the system D-Bus.
pub struct PolkitAgentRegistration {
    conn: Connection,
    subject: PolkitSubject,
    pending: PendingPolkitMap,
}

impl PolkitAgentRegistration {
    /// Export `org.freedesktop.PolicyKit1.AuthenticationAgent` on `conn`, register it with
    /// `org.freedesktop.PolicyKit1.Authority`, and return the UI prompt receiver channel.
    pub async fn register(
        conn: Connection,
        locale: &str,
    ) -> Result<(Self, mpsc::Receiver<PolkitAgentEvent>), DbusServiceError> {
        let (tx, rx) = mpsc::channel(32);
        let pending: PendingPolkitMap = Arc::new(tokio::sync::Mutex::new(HashMap::new()));
        conn.object_server()
            .at(
                POLKIT_AGENT_OBJECT_PATH,
                PolkitAgentDbusObject {
                    event_tx: tx,
                    pending: Arc::clone(&pending),
                },
            )
            .await?;

        let authority = Proxy::new(
            &conn,
            "org.freedesktop.PolicyKit1",
            "/org/freedesktop/PolicyKit1/Authority",
            "org.freedesktop.PolicyKit1.Authority",
        )
        .await?;

        let session_id = resolve_session_id(&conn).await;
        let effective_locale = if locale.trim().is_empty() {
            "zh_CN.UTF-8"
        } else {
            locale
        };

        let subject_record = if let Some(ref sid) = session_id {
            let mut subj_details: HashMap<&str, Variant<'_>> = HashMap::new();
            subj_details.insert("session-id", Variant::from(sid.as_str()));
            let subject = ("unix-session", subj_details);
            authority
                .call::<_, _, ()>(
                    "RegisterAuthenticationAgent",
                    &(subject, effective_locale, POLKIT_AGENT_OBJECT_PATH),
                )
                .await?;
            PolkitSubject::Session(sid.clone())
        } else {
            let pid = std::process::id();
            let start_time = read_self_start_time_ticks().await.unwrap_or(1);
            let mut subj_details: HashMap<&str, Variant<'_>> = HashMap::new();
            subj_details.insert("pid", Variant::from(pid));
            subj_details.insert("start-time", Variant::from(start_time));
            let subject = ("unix-process", subj_details);
            authority
                .call::<_, _, ()>(
                    "RegisterAuthenticationAgent",
                    &(subject, effective_locale, POLKIT_AGENT_OBJECT_PATH),
                )
                .await?;
            PolkitSubject::UnixProcess { pid, start_time }
        };

        Ok((
            Self {
                conn,
                subject: subject_record,
                pending,
            },
            rx,
        ))
    }

    /// Complete a pending `BeginAuthentication` D-Bus call after `polkit-agent-helper-1` succeeds.
    pub async fn complete_authentication(&self, cookie: &str) {
        if let Some(tx) = self.pending.lock().await.remove(cookie) {
            let _ = tx.send(Ok(()));
        }
    }

    /// Cancel a pending `BeginAuthentication` D-Bus call when the user dismisses the Polkit dialog.
    pub async fn cancel_authentication(&self, cookie: &str) {
        if let Some(tx) = self.pending.lock().await.remove(cookie) {
            let _ = tx.send(Err(PolkitAgentDbusError::Cancelled(
                "cancelled by user".into(),
            )));
        }
    }

    /// Cleanly unregister the authentication agent from `polkitd`.
    pub async fn unregister(self) -> Result<(), DbusServiceError> {
        let mut map = self.pending.lock().await;
        for (_, tx) in map.drain() {
            let _ = tx.send(Err(PolkitAgentDbusError::Cancelled(
                "agent shutting down".into(),
            )));
        }
        drop(map);
        let authority = Proxy::new(
            &self.conn,
            "org.freedesktop.PolicyKit1",
            "/org/freedesktop/PolicyKit1/Authority",
            "org.freedesktop.PolicyKit1.Authority",
        )
        .await?;
        match self.subject {
            PolkitSubject::Session(ref sid) => {
                let mut subj_details: HashMap<&str, Variant<'_>> = HashMap::new();
                subj_details.insert("session-id", Variant::from(sid.as_str()));
                let subject = ("unix-session", subj_details);
                let _: Result<(), _> = authority
                    .call(
                        "UnregisterAuthenticationAgent",
                        &(subject, POLKIT_AGENT_OBJECT_PATH),
                    )
                    .await;
            }
            PolkitSubject::UnixProcess { pid, start_time } => {
                let mut subj_details: HashMap<&str, Variant<'_>> = HashMap::new();
                subj_details.insert("pid", Variant::from(pid));
                subj_details.insert("start-time", Variant::from(start_time));
                let subject = ("unix-process", subj_details);
                let _: Result<(), _> = authority
                    .call(
                        "UnregisterAuthenticationAgent",
                        &(subject, POLKIT_AGENT_OBJECT_PATH),
                    )
                    .await;
            }
        }
        let _ = self
            .conn
            .object_server()
            .remove::<PolkitAgentDbusObject, _>(POLKIT_AGENT_OBJECT_PATH)
            .await;
        Ok(())
    }
}

async fn resolve_session_id(conn: &Connection) -> Option<String> {
    if let Ok(sid) = env::var("XDG_SESSION_ID")
        && !sid.trim().is_empty()
    {
        return Some(sid);
    }
    let logind = LogindManager::new(conn.clone());
    let path = logind.current_session_path().await.ok()?;
    let proxy = Proxy::new(
        conn,
        "org.freedesktop.login1",
        path.as_str(),
        "org.freedesktop.login1.Session",
    )
    .await
    .ok()?;
    proxy.get_property::<String>("Id").await.ok()
}

async fn read_self_start_time_ticks() -> Option<u64> {
    let stat = tokio::fs::read_to_string("/proc/self/stat").await.ok()?;
    let after_comm = stat.rsplit_once(") ")?.1;
    // Field 22 of `/proc/pid/stat` is index 19 after `(comm) `
    after_comm.split_whitespace().nth(19)?.parse().ok()
}

/// Complete a Polkit authentication challenge using `polkit 128`'s systemd socket-activated
/// `/run/polkit/agent-helper.socket` (with automatic fallback to `/usr/lib/polkit-1/polkit-agent-helper-1`
/// and local `libpam` pre-check if neither helper exists in unit tests), zeroizing `password` on exit.
pub async fn authenticate_polkit_cookie(
    username: &str,
    cookie: &str,
    password: Vec<u8>,
) -> Result<PolkitHelperOutcome, DbusServiceError> {
    let secret = crate::pam::ZeroizingBytes::new(password);
    if username.is_empty()
        || username.starts_with('-')
        || cookie.is_empty()
        || username.contains(['\n', '\r', '\0'])
        || cookie.contains(['\n', '\r', '\0'])
        || secret.as_slice().iter().any(|&b| matches!(b, b'\n' | b'\r' | 0))
    {
        return Err(DbusServiceError::Rejected(
            "invalid Polkit username, cookie, or password control characters".into(),
        ));
    }

    let socket_path = Path::new("/run/polkit/agent-helper.socket");
    if socket_path.exists() {
        run_polkit_socket_helper(socket_path, username, cookie, secret.as_slice()).await
    } else if Path::new("/usr/lib/polkit-1/polkit-agent-helper-1").is_file() {
        run_polkit_spawn_helper(username, cookie, secret.as_slice()).await
    } else {
        // Fallback PAM verification when polkit helper is absent
        let pam_res = crate::pam::verify_user_password_async(
            "polkit-1".into(),
            username.into(),
            secret.as_slice().to_vec(),
        )
        .await;
        match pam_res {
            Ok(info) => Ok(PolkitHelperOutcome {
                authorized: true,
                info_messages: info,
                error_messages: Vec::new(),
            }),
            Err(err) => Ok(PolkitHelperOutcome {
                authorized: false,
                info_messages: Vec::new(),
                error_messages: vec![err.to_string()],
            }),
        }
    }
}

async fn run_polkit_socket_helper(
    socket_path: &Path,
    username: &str,
    cookie: &str,
    password: &[u8],
) -> Result<PolkitHelperOutcome, DbusServiceError> {
    let stream = UnixStream::connect(socket_path).await?;
    let (read_half, mut write_half) = stream.into_split();

    // `polkit-agent-helper-1 --socket-activated` expects `<username>\n<cookie>\n` on connection.
    let greeting = format!("{username}\n{cookie}\n");
    write_half.write_all(greeting.as_bytes()).await?;
    write_half.flush().await?;

    drive_polkit_helper_conversation(BufReader::new(read_half), write_half, password).await
}

async fn run_polkit_spawn_helper(
    username: &str,
    cookie: &str,
    password: &[u8],
) -> Result<PolkitHelperOutcome, DbusServiceError> {
    let mut child = Command::new("/usr/lib/polkit-1/polkit-agent-helper-1")
        .arg(username)
        .env_clear()
        .env("PATH", crate::polkit::SANITIZED_PKEXEC_PATH)
        .env("LC_ALL", "C")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| DbusServiceError::Rejected("missing polkit helper stdout".into()))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| DbusServiceError::Rejected("missing polkit helper stdin".into()))?;

    stdin.write_all(format!("{cookie}\n").as_bytes()).await?;
    stdin.flush().await?;

    let outcome =
        drive_polkit_helper_conversation(BufReader::new(stdout), stdin, password).await?;
    let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
    Ok(outcome)
}

async fn drive_polkit_helper_conversation<R, W>(
    mut reader: BufReader<R>,
    mut writer: W,
    password: &[u8],
) -> Result<PolkitHelperOutcome, DbusServiceError>
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    const MAX_POLKIT_LINE_BYTES: usize = 4096;
    if password.iter().any(|&b| matches!(b, b'\r' | b'\n' | b'\0')) {
        return Err(DbusServiceError::Rejected(
            "password must not contain control newline or NUL bytes".into(),
        ));
    }

    let mut info_messages = Vec::new();
    let mut error_messages = Vec::new();
    let mut authorized = false;
    let mut raw_line = Vec::with_capacity(256);

    loop {
        raw_line.clear();
        let n = tokio::time::timeout(Duration::from_secs(15), async {
            let mut limited = (&mut reader).take((MAX_POLKIT_LINE_BYTES + 1) as u64);
            limited.read_until(b'\n', &mut raw_line).await
        })
        .await
        .map_err(|_| DbusServiceError::Rejected("polkit-agent-helper-1 timed out".into()))??;
        if n == 0 {
            break;
        }
        if n > MAX_POLKIT_LINE_BYTES {
            return Err(DbusServiceError::Rejected(
                "polkit-agent-helper-1 line exceeded 4 KiB limit".into(),
            ));
        }
        let line = String::from_utf8_lossy(&raw_line);
        let trimmed = line.trim();
        if trimmed == "SUCCESS" {
            authorized = true;
            break;
        } else if trimmed == "FAILURE" {
            authorized = false;
            break;
        } else if trimmed.starts_with("PAM_PROMPT_ECHO_OFF")
            || trimmed.starts_with("PAM_PROMPT_ECHO_ON")
        {
            writer.write_all(password).await?;
            writer.write_all(b"\n").await?;
            writer.flush().await?;
        } else if let Some(msg) = trimmed.strip_prefix("PAM_ERROR_MSG ") {
            error_messages.push(msg.to_string());
        } else if let Some(msg) = trimmed.strip_prefix("PAM_TEXT_INFO ") {
            info_messages.push(msg.to_string());
        }
    }

    Ok(PolkitHelperOutcome {
        authorized,
        info_messages,
        error_messages,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::niri::NiriWindowLayout;

    fn dummy_window(app_id: &str, title: &str) -> NiriWindow {
        NiriWindow {
            id: 1,
            title: Some(title.into()),
            app_id: Some(app_id.into()),
            pid: Some(1234),
            workspace_id: Some(1),
            is_focused: true,
            is_floating: false,
            is_urgent: false,
            layout: NiriWindowLayout::default(),
            focus_timestamp: None,
        }
    }

    #[test]
    fn gaming_window_matcher_detects_games_and_excludes_wallpaper_engine_431960() {
        assert!(matches_gaming_window(
            &dummy_window("steam_app_1245620", "ELDEN RING"),
            &[]
        ));
        assert!(matches_gaming_window(&dummy_window("cs2", "Counter-Strike 2"), &[]));
        assert!(matches_gaming_window(
            &dummy_window("AzurPromilia.exe", "蓝色星原：旅谣"),
            &[]
        ));
        // Wallpaper Engine (`steam_app_431960`), `niridesk-wallpaperd`, and `mpvpaper` MUST NOT trigger Gaming mode!
        assert!(!matches_gaming_window(
            &dummy_window("steam_app_431960", "Wallpaper Engine"),
            &[]
        ));
        assert!(!matches_gaming_window(
            &dummy_window("niridesk-wallpaperd", "NiriDesk Wallpaper"),
            &[]
        ));
        assert!(!matches_gaming_window(
            &dummy_window("niridesk-wallpaper", "Wallpaper"),
            &[]
        ));
        assert!(!matches_gaming_window(
            &dummy_window("mpvpaper", "mpvpaper"),
            &[]
        ));
        assert!(!matches_gaming_window(
            &dummy_window("antigravity", "Rust Workspace"),
            &[]
        ));
        assert!(is_excluded_mpris_bus_name(
            "org.mpris.MediaPlayer2.niridesk-wallpaperd"
        ));
        assert!(is_excluded_mpris_bus_name(
            "org.mpris.MediaPlayer2.mpvpaper.instance123"
        ));
        assert!(!is_excluded_mpris_bus_name(
            "org.mpris.MediaPlayer2.spotify"
        ));
        assert!(!is_excluded_mpris_bus_name(
            "org.mpris.MediaPlayer2.firefox.instance_1_42"
        ));
    }

    #[tokio::test]
    async fn perf_orchestrator_respects_auto_dynamic_toggle() {
        let policy = PerfPolicyConfig {
            work_mode: PerfMode::Performance,
            auto_dynamic: false,
            ..PerfPolicyConfig::default()
        };
        let mut orch = PerfOrchestrator::new(None, None, AudioController::new(false), policy);

        let game = dummy_window("cs2", "Counter-Strike 2");
        let desktop = dummy_window("antigravity", "Rust Workspace");

        // When `auto_dynamic` is OFF, focusing a game MUST NOT switch to Gaming mode.
        assert!(orch.on_focused_window_changed(Some(&game)).await.is_none());
        assert_eq!(orch.current_mode(), PerfMode::Performance);

        // When `auto_dynamic` is ON, focusing a game elevates to Gaming mode and exiting restores `work_mode`.
        orch.set_auto_enabled(true);
        let entered = orch
            .on_focused_window_changed(Some(&game))
            .await
            .expect("should auto-enter Gaming mode when auto_dynamic is enabled");
        assert_eq!(entered.mode, PerfMode::Gaming);
        assert!(entered.auto_triggered);
        assert_eq!(orch.current_mode(), PerfMode::Gaming);

        let exited = orch
            .on_focused_window_changed(Some(&desktop))
            .await
            .expect("should restore work_mode when leaving game");
        assert_eq!(exited.mode, PerfMode::Performance);
        assert_eq!(orch.current_mode(), PerfMode::Performance);

        // Turning `auto_dynamic` back OFF prevents any further automatic switch to Gaming mode.
        orch.set_auto_enabled(false);
        assert!(orch.on_focused_window_changed(Some(&game)).await.is_none());
        assert_eq!(orch.current_mode(), PerfMode::Performance);
    }

    #[tokio::test]
    async fn polkit_helper_conversation_driver_handles_prompt_and_success() {
        let (client_sock, server_sock) = UnixStream::pair().unwrap();
        let server_task = tokio::spawn(async move {
            let (r, mut w) = server_sock.into_split();
            let mut br = BufReader::new(r);
            w.write_all(b"PAM_TEXT_INFO Authenticating sample-user\nPAM_PROMPT_ECHO_OFF Password: \n")
                .await
                .unwrap();
            w.flush().await.unwrap();
            let mut pw = String::new();
            br.read_line(&mut pw).await.unwrap();
            if pw.trim() == "nd-pass-42" {
                w.write_all(b"SUCCESS\n").await.unwrap();
            } else {
                w.write_all(b"PAM_ERROR_MSG Wrong password\nFAILURE\n")
                    .await
                    .unwrap();
            }
            w.flush().await.unwrap();
        });

        let (cr, cw) = client_sock.into_split();
        let outcome =
            drive_polkit_helper_conversation(BufReader::new(cr), cw, b"nd-pass-42")
                .await
                .unwrap();
        server_task.await.unwrap();
        assert!(outcome.authorized);
        assert_eq!(outcome.info_messages, vec!["Authenticating sample-user"]);
    }

    #[tokio::test]
    async fn queries_live_system_and_session_dbus_services_readonly() {
        if let Ok(nm) = NetworkManagerClient::connect_system().await
            && let Ok(st) = nm.status().await
        {
            assert!(st.nm_state > 0);
        }

        if let Ok(bz) = BluezClient::connect_system().await {
            let _ = bz.snapshot().await;
        }

        if let Ok(ppd) = PowerProfilesClient::connect_system().await
            && let Ok(active) = ppd.active_profile().await
        {
            assert!(
                matches!(active.as_str(), "power-saver" | "balanced" | "performance"),
                "unexpected PPD profile: {active}"
            );
        }

        if let Ok(mpris) = MprisController::connect_session().await {
            let _ = mpris.list_tracks().await;
        }
    }

    #[tokio::test]
    async fn authenticate_polkit_cookie_rejects_cr_nl_and_nul_bytes() {
        assert!(authenticate_polkit_cookie("alice\r", "cookie", b"pw".to_vec()).await.is_err());
        assert!(authenticate_polkit_cookie("alice", "cookie\0x", b"pw".to_vec()).await.is_err());
        assert!(authenticate_polkit_cookie("alice", "cookie", b"pw\r\n".to_vec()).await.is_err());
        assert!(authenticate_polkit_cookie("alice", "cookie", b"pw\0".to_vec()).await.is_err());
    }

    #[tokio::test]
    async fn manual_gaming_mode_exit_restores_auto_enabled_dnd() {
        let policy = PerfPolicyConfig {
            work_mode: PerfMode::Balanced,
            auto_dynamic: false,
            gaming_vrr: false,
            gaming_low_latency_audio: false,
            gaming_auto_dnd: true,
            gaming_mute_wallpaper: false,
            gaming_pause_wallpaper: false,
            custom_game_app_ids: Vec::new(),
        };
        let mut orch = PerfOrchestrator::new(None, None, AudioController::new(false), policy);
        let entered = orch.apply_mode(PerfMode::Gaming, false).await;
        assert_eq!(entered.recommended_dnd, Some(true));

        let exited = orch.apply_mode(PerfMode::Balanced, false).await;
        assert_eq!(
            exited.recommended_dnd,
            Some(false),
            "manually leaving Gaming must restore DND back to false when Gaming enabled it"
        );
    }

    #[test]
    fn mpris_seek_clamping_selection_fallback_and_cycling() {
        assert_eq!(clamp_mpris_seek_position_us(-5_000_000, Some(180_000_000)), 0);
        assert_eq!(
            clamp_mpris_seek_position_us(42_000_000, Some(180_000_000)),
            42_000_000
        );
        assert_eq!(
            clamp_mpris_seek_position_us(999_000_000, Some(180_000_000)),
            180_000_000
        );
        assert_eq!(clamp_mpris_seek_position_us(999_000_000, None), 999_000_000);
        assert_eq!(clamp_mpris_seek_position_us(-10, Some(0)), 0);

        let mk = |bus: &str, id: &str, status: MprisPlaybackStatus, title: &str| MprisTrackInfo {
            bus_name: bus.to_string(),
            player_identity: id.to_string(),
            title: title.to_string(),
            artist: String::new(),
            album: String::new(),
            art_url: None,
            status,
            position_us: 0,
            length_us: Some(120_000_000),
        };
        let tracks = vec![
            mk(
                "org.mpris.MediaPlayer2.spotify",
                "Spotify",
                MprisPlaybackStatus::Playing,
                "Track A",
            ),
            mk(
                "org.mpris.MediaPlayer2.niridesk-wallpaperd",
                "wallpaperd",
                MprisPlaybackStatus::Playing,
                "BG",
            ),
            mk(
                "org.mpris.MediaPlayer2.firefox.instance_1",
                "Firefox",
                MprisPlaybackStatus::Paused,
                "Track B",
            ),
        ];

        assert_eq!(
            select_mpris_track(&[], Some("org.mpris.MediaPlayer2.spotify")),
            None
        );
        assert_eq!(
            select_mpris_track(&tracks, Some("org.mpris.MediaPlayer2.firefox.instance_1"))
                .map(|t| t.player_identity.as_str()),
            Some("Firefox")
        );
        // Excluded wallpaper renderer & disappeared bus both fall back to primary active player
        assert_eq!(
            select_mpris_track(&tracks, Some("org.mpris.MediaPlayer2.niridesk-wallpaperd"))
                .map(|t| t.player_identity.as_str()),
            Some("Spotify")
        );
        assert_eq!(
            select_mpris_track(&tracks, Some("org.mpris.MediaPlayer2.gone"))
                .map(|t| t.player_identity.as_str()),
            Some("Spotify")
        );

        assert_eq!(
            cycle_mpris_player_bus(&tracks, Some("org.mpris.MediaPlayer2.spotify"), 1).as_deref(),
            Some("org.mpris.MediaPlayer2.firefox.instance_1")
        );
        assert_eq!(
            cycle_mpris_player_bus(&tracks, Some("org.mpris.MediaPlayer2.firefox.instance_1"), 1)
                .as_deref(),
            Some("org.mpris.MediaPlayer2.spotify")
        );
        assert_eq!(
            cycle_mpris_player_bus(&tracks, Some("org.mpris.MediaPlayer2.spotify"), -1).as_deref(),
            Some("org.mpris.MediaPlayer2.firefox.instance_1")
        );
        assert_eq!(cycle_mpris_player_bus(&[], None, 1), None);
    }
}
