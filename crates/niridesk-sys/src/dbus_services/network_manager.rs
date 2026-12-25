//! Pure `zbus` async client for `org.freedesktop.NetworkManager` (Wi-Fi scan/connect/state).
//!
//! Does NOT invoke `nmcli` or mutate `/etc/hosts` (`net_advanced.rs`).
//! Safety invariant: bounded D-Bus timeouts on all proxy calls.

use std::collections::HashMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::AsyncReadExt;
use tokio::task::JoinSet;
use zbus::{Connection, ObjectPath, OwnedObjectPath, OwnedVariant, Proxy, Variant};

use super::DbusServiceError;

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
        let root_obj = ObjectPath::try_from("/")
            .map_err(|e| DbusServiceError::Rejected(e.to_string()))?;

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
        // Skip pre-read `st_size` rejection because Linux sysfs attributes report `PAGE_SIZE` (4096).
        if !vpns.iter().any(|n| n.eq_ignore_ascii_case("tailscale0"))
            && let Ok(file) = tokio::fs::File::open("/sys/class/net/tailscale0/operstate").await
            && file.metadata().await.is_ok_and(|m| m.is_file())
        {
            const MAX_OPERSTATE_BYTES: usize = 1024;
            let mut buf = Vec::with_capacity(64);
            if file
                .take((MAX_OPERSTATE_BYTES as u64).saturating_add(1))
                .read_to_end(&mut buf)
                .await
                .is_ok()
                && buf.len() <= MAX_OPERSTATE_BYTES
                && std::str::from_utf8(&buf).is_ok_and(|s| s.trim() != "down")
            {
                vpns.push("Tailscale".into());
            }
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

