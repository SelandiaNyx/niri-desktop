//! Read-only status for Shell and Studio. Request a scan only through
//! a reviewed Wi-Fi catalog radio, never through a generic client.
//! Only the already running, verified NM owner is queried. Runtime writes
//! live in nm_settings::profiles and require opaque reviewed targets.
//! An SSID or network name alone cannot authorize any state change.

use serde::{Deserialize, Serialize};
use zbus::Connection;

use super::{
    DBUS_CONNECT_TIMEOUT, DbusServiceError,
    nm_settings::profiles::{self, wifi},
    passive::connect_local,
    with_dbus_timeout,
};

#[cfg(test)]
pub(super) fn sanitize_wifi_ssid(raw: &[u8]) -> String {
    super::sanitize_display_text(&String::from_utf8_lossy(raw), 32)
}

pub(super) fn is_valid_wifi_ssid(ssid: &str) -> bool {
    !ssid.is_empty()
        && ssid.len() <= 32
        && !ssid
            .chars()
            .any(|c| c.is_control() || super::is_bidi_or_format_char(c))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WifiSecurity {
    Open,
    Wep,
    Wpa2,
    Wpa3,
    Enterprise,
    Wpa,
    Owe,
    Unsupported,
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
    /// Positive evidence only. A false value includes a failed VPN probe.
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
        with_dbus_timeout(DBUS_CONNECT_TIMEOUT, "NM connect_system", async {
            Ok(Self::new(connect_local().await?))
        })
        .await
    }

    pub async fn status(&self) -> Result<NetworkStatus, DbusServiceError> {
        wifi::status_on(&self.conn).await.map_err(unavailable)
    }

    pub async fn list_access_points(&self) -> Result<Vec<WifiAccessPoint>, DbusServiceError> {
        wifi::summaries_on(&self.conn).await.map_err(unavailable)
    }

    /// A single passive view of the status and cached access points.
    /// Unlike separate status/list calls, this checks the same NM owner.
    pub async fn wifi_catalog(&self) -> Result<wifi::Catalog, DbusServiceError> {
        wifi::catalog_on(&self.conn).await.map_err(unavailable)
    }

    pub async fn vpn_connections(&self) -> Result<Vec<String>, DbusServiceError> {
        profiles::active_on(&self.conn)
            .await
            .map(|tunnels| tunnels.into_iter().map(|t| t.name).collect())
            .map_err(unavailable)
    }
}

fn unavailable(_: profiles::Issue) -> DbusServiceError {
    DbusServiceError::Rejected("NetworkManager operation unavailable".into())
}

/// Advertised security family, never evidence of successful encryption.
/// Keep old WPA distinct from RSN and never infer open Wi-Fi from an
/// unknown protected key-management method.
pub fn classify_nm_wifi_security(flags: u32, wpa: u32, rsn: u32) -> WifiSecurity {
    // NM80211ApSecurityFlags: low eight bits describe ciphers. Unknown
    // flags and ambiguous key management must not become a password
    // prompt or a silent downgrade to an open or personal network.
    let management = rsn & !0xff;
    if flags & !0x0f != 0 || (wpa | rsn) & !0x3fff != 0 {
        WifiSecurity::Unsupported
    } else if (wpa | rsn) & (0x200 | 0x2000) != 0 {
        WifiSecurity::Enterprise
    } else if wpa & !0x1ff != 0 {
        WifiSecurity::Unsupported
    } else if matches!(management, 0x400 | 0x500) {
        WifiSecurity::Wpa3
    } else if management == 0x100 {
        WifiSecurity::Wpa2
    } else if management == 0x800 && wpa == 0 {
        WifiSecurity::Owe
    } else if rsn == 0 && wpa & 0x100 != 0 {
        WifiSecurity::Wpa
    } else if rsn != 0 || wpa != 0 {
        WifiSecurity::Unsupported
    } else if flags & 1 != 0 {
        WifiSecurity::Wep
    } else {
        WifiSecurity::Open
    }
}
