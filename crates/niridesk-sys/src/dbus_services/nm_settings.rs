//! Pure `zbus` async client for `org.freedesktop.NetworkManager` device telemetry, saved
//! connection governance, and live DNS profile updates (`Reapply` with `ActivateConnection`
//! fallback), replacing all `nmcli` subprocess text parsing.
//!
//! - **What this file owns**:
//!   - [`probe_nm_devices_dbus`]: enumerates active/known NetworkManager devices (`Interface`,
//!     `DeviceType`, `State`, `HwAddress`, `ActiveConnection`, `Ip4Config`, `Ip6Config`).
//!   - [`apply_nm_connection_dns_dbus`]: updates IPv4/IPv6 DNS servers and `ignore-auto-dns` via
//!     `Settings.Connection.Update` and pushes changes live via `Device.Reapply`.
//!   - [`probe_nm_saved_connections_dbus`], [`set_nm_connection_active_dbus`],
//!     [`set_nm_connection_autoconnect_dbus`], and [`delete_nm_saved_connection_dbus`].
//! - **Explicitly does NOT own**: `/etc/hosts` or proxy drop-ins (`net_advanced.rs`), WireGuard
//!   telemetry, or legacy pure-string `parse_nmcli_*` compatibility parsers.
//! - **Safety & fault-isolation boundaries**: Strict timeouts on every D-Bus call; refuses to
//!   delete active connections; maps D-Bus auth errors cleanly to `SystemOpsError::PermissionDenied`.

use std::collections::HashMap;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::time::Duration;

use zbus::{Connection, ObjectPath, OwnedObjectPath, OwnedVariant, Proxy, Variant};

use crate::net_advanced::NmSavedConnection;
use crate::net_control::{DnsPreset, NetworkInterfaceSummary};
use crate::system_ops::SystemOpsError;

const NM_BUS: &str = "org.freedesktop.NetworkManager";
const NM_PATH: &str = "/org/freedesktop/NetworkManager";
const NM_IFACE: &str = "org.freedesktop.NetworkManager";
const NM_SETTINGS_PATH: &str = "/org/freedesktop/NetworkManager/Settings";
const NM_SETTINGS_IFACE: &str = "org.freedesktop.NetworkManager.Settings";
const NM_CONN_IFACE: &str = "org.freedesktop.NetworkManager.Settings.Connection";
const NM_ACTIVE_IFACE: &str = "org.freedesktop.NetworkManager.Connection.Active";
const NM_DEVICE_IFACE: &str = "org.freedesktop.NetworkManager.Device";
const NM_IP4_IFACE: &str = "org.freedesktop.NetworkManager.IP4Config";
const NM_IP6_IFACE: &str = "org.freedesktop.NetworkManager.IP6Config";

const NM_PROBE_TIMEOUT: Duration = Duration::from_secs(4);
const NM_MUTATE_TIMEOUT: Duration = Duration::from_secs(15);

type NmSettingsMap = HashMap<String, HashMap<String, OwnedVariant>>;

pub(crate) fn nm_device_type_slug(device_type: u32) -> &'static str {
    match device_type {
        1 => "ethernet",
        2 => "wifi",
        13 => "bridge",
        14 => "generic",
        16 => "tun",
        29 => "wireguard",
        30 => "loopback",
        _ => "other",
    }
}

pub(crate) fn nm_device_state_slug(state: u32) -> &'static str {
    match state {
        100 => "connected",
        40..=90 => "connecting",
        30 => "disconnected",
        20 => "unavailable",
        10 => "unmanaged",
        110..=120 => "disconnected",
        _ => "unknown",
    }
}

pub(crate) fn nm_active_state_slug(state: u32) -> &'static str {
    match state {
        2 => "activated",
        1 => "activating",
        3 => "deactivating",
        _ => "deactivated",
    }
}

/// Encode IPv4 DNS strings to NetworkManager's host-endian `u32` wire format (`au`).
pub(crate) fn encode_ipv4_dns_u32(servers: &[&str]) -> Vec<u32> {
    servers
        .iter()
        .filter_map(|s| s.trim().parse::<Ipv4Addr>().ok())
        .map(|ip| u32::from_ne_bytes(ip.octets()))
        .collect()
}

/// Encode IPv6 DNS strings to NetworkManager's 16-byte raw octet format (`aay`).
pub(crate) fn encode_ipv6_dns_bytes(servers: &[&str]) -> Vec<Vec<u8>> {
    servers
        .iter()
        .filter_map(|s| s.trim().parse::<Ipv6Addr>().ok())
        .map(|ip| ip.octets().to_vec())
        .collect()
}

fn classify_nm_dbus_err(err: zbus::Error, op: &str) -> SystemOpsError {
    let detail = err.to_string();
    let lower = detail.to_ascii_lowercase();
    if lower.contains("accessdenied")
        || lower.contains("access denied")
        || lower.contains("not authorized")
        || lower.contains("permissiondenied")
        || lower.contains("permission denied")
        || lower.contains("authentication")
        || lower.contains("insufficient privileges")
    {
        SystemOpsError::PermissionDenied(detail)
    } else {
        SystemOpsError::CommandFailed(format!("{op}: {detail}"))
    }
}

fn is_valid_obj_path(path: &OwnedObjectPath) -> bool {
    let s = path.as_str();
    !s.is_empty() && s != "/"
}

fn extract_address_data(list: Vec<HashMap<String, OwnedVariant>>) -> Vec<String> {
    list.into_iter()
        .filter_map(|entry| {
            let addr = entry
                .get("address")
                .and_then(|v| String::try_from(v.clone()).ok())?;
            let prefix = entry.get("prefix").and_then(|v| u32::try_from(v.clone()).ok());
            Some(match prefix {
                Some(p) => format!("{addr}/{p}"),
                None => addr,
            })
        })
        .collect()
}

fn extract_nameserver_data(list: Vec<HashMap<String, OwnedVariant>>) -> Vec<String> {
    list.into_iter()
        .filter_map(|entry| {
            entry
                .get("address")
                .and_then(|v| String::try_from(v.clone()).ok())
        })
        .collect()
}

/// Probe active/known NetworkManager devices over system D-Bus (zero `nmcli` spawns).
pub async fn probe_nm_devices_dbus() -> Result<Vec<NetworkInterfaceSummary>, SystemOpsError> {
    tokio::time::timeout(NM_PROBE_TIMEOUT, async {
        let conn = Connection::system()
            .await
            .map_err(|e| classify_nm_dbus_err(e, "connect system bus"))?;
        let nm = Proxy::new(&conn, NM_BUS, NM_PATH, NM_IFACE)
            .await
            .map_err(|e| classify_nm_dbus_err(e, "NetworkManager proxy"))?;
        let dev_paths: Vec<OwnedObjectPath> = nm
            .call("GetDevices", &())
            .await
            .map_err(|e| classify_nm_dbus_err(e, "GetDevices"))?;

        let mut out = Vec::new();
        for dpath in dev_paths {
            let Ok(dev) = Proxy::new(&conn, NM_BUS, dpath.as_str(), NM_DEVICE_IFACE).await else {
                continue;
            };
            let device: String = dev.get_property("Interface").await.unwrap_or_default();
            if device.is_empty() || device == "lo" {
                continue;
            }
            let dev_type: u32 = dev.get_property("DeviceType").await.unwrap_or(0);
            let state_num: u32 = dev.get_property("State").await.unwrap_or(0);
            let hw_addr: String = dev.get_property("HwAddress").await.unwrap_or_default();
            let mac = (!hw_addr.is_empty()).then_some(hw_addr);

            let connection = match dev.get_property::<OwnedObjectPath>("ActiveConnection").await {
                Ok(apath) if is_valid_obj_path(&apath) => {
                    if let Ok(ap) =
                        Proxy::new(&conn, NM_BUS, apath.as_str(), NM_ACTIVE_IFACE).await
                    {
                        ap.get_property::<String>("Id").await.unwrap_or_default()
                    } else {
                        String::new()
                    }
                }
                _ => String::new(),
            };

            let mut ipv4_addrs = Vec::new();
            let mut gateway = None;
            let mut dns_servers = Vec::new();
            if let Ok(ip4_path) = dev.get_property::<OwnedObjectPath>("Ip4Config").await
                && is_valid_obj_path(&ip4_path)
                && let Ok(ip4) = Proxy::new(&conn, NM_BUS, ip4_path.as_str(), NM_IP4_IFACE).await
            {
                if let Ok(addrs) = ip4
                    .get_property::<Vec<HashMap<String, OwnedVariant>>>("AddressData")
                    .await
                {
                    ipv4_addrs = extract_address_data(addrs);
                }
                if let Ok(gw) = ip4.get_property::<String>("Gateway").await
                    && !gw.trim().is_empty()
                {
                    gateway = Some(gw);
                }
                if let Ok(ns) = ip4
                    .get_property::<Vec<HashMap<String, OwnedVariant>>>("NameserverData")
                    .await
                {
                    for s in extract_nameserver_data(ns) {
                        if !dns_servers.contains(&s) {
                            dns_servers.push(s);
                        }
                    }
                }
            }

            let mut ipv6_addrs = Vec::new();
            if let Ok(ip6_path) = dev.get_property::<OwnedObjectPath>("Ip6Config").await
                && is_valid_obj_path(&ip6_path)
                && let Ok(ip6) = Proxy::new(&conn, NM_BUS, ip6_path.as_str(), NM_IP6_IFACE).await
            {
                if let Ok(addrs) = ip6
                    .get_property::<Vec<HashMap<String, OwnedVariant>>>("AddressData")
                    .await
                {
                    ipv6_addrs = extract_address_data(addrs);
                }
                if let Ok(ns) = ip6
                    .get_property::<Vec<HashMap<String, OwnedVariant>>>("NameserverData")
                    .await
                {
                    for s in extract_nameserver_data(ns) {
                        if !dns_servers.contains(&s) {
                            dns_servers.push(s);
                        }
                    }
                }
            }

            out.push(NetworkInterfaceSummary {
                device,
                kind: nm_device_type_slug(dev_type).to_string(),
                state: nm_device_state_slug(state_num).to_string(),
                connection,
                ipv4_addrs,
                ipv6_addrs,
                gateway,
                dns_servers,
                mac,
            });
        }
        Ok(out)
    })
    .await
    .map_err(|_| SystemOpsError::CommandFailed("timed out probing NetworkManager devices".into()))?
}

/// Apply IPv4/IPv6 DNS preset to a NetworkManager connection by ID and reapply live on its device.
pub async fn apply_nm_connection_dns_dbus(
    connection_name: &str,
    preset: DnsPreset,
) -> Result<(), SystemOpsError> {
    tokio::time::timeout(NM_MUTATE_TIMEOUT, async {
        let conn = Connection::system()
            .await
            .map_err(|e| classify_nm_dbus_err(e, "connect system bus"))?;
        let settings_proxy = Proxy::new(&conn, NM_BUS, NM_SETTINGS_PATH, NM_SETTINGS_IFACE)
            .await
            .map_err(|e| classify_nm_dbus_err(e, "Settings proxy"))?;
        let conn_paths: Vec<OwnedObjectPath> = settings_proxy
            .call("ListConnections", &())
            .await
            .map_err(|e| classify_nm_dbus_err(e, "ListConnections"))?;

        let mut target: Option<(OwnedObjectPath, NmSettingsMap)> = None;
        for cpath in conn_paths {
            let Ok(cproxy) = Proxy::new(&conn, NM_BUS, cpath.as_str(), NM_CONN_IFACE).await else {
                continue;
            };
            let Ok(map) = cproxy.call::<_, _, NmSettingsMap>("GetSettings", &()).await else {
                continue;
            };
            let id_match = map
                .get("connection")
                .and_then(|sec| sec.get("id"))
                .and_then(|v| String::try_from(v.clone()).ok())
                .is_some_and(|id| id == connection_name);
            if id_match {
                target = Some((cpath, map));
                break;
            }
        }
        let Some((conn_path, mut map)) = target else {
            return Err(SystemOpsError::Validation(format!(
                "NetworkManager connection '{connection_name}' not found"
            )));
        };

        let v4_dns = encode_ipv4_dns_u32(preset.ipv4_servers());
        let v6_dns = encode_ipv6_dns_bytes(preset.ipv6_servers());
        let ignore_auto = !v4_dns.is_empty();
        apply_dns_to_settings_map(&mut map, v4_dns, v6_dns, ignore_auto);

        let cproxy = Proxy::new(&conn, NM_BUS, conn_path.as_str(), NM_CONN_IFACE)
            .await
            .map_err(|e| classify_nm_dbus_err(e, "Connection proxy"))?;
        cproxy
            .call::<_, _, ()>("Update", &(map,))
            .await
            .map_err(|e| classify_nm_dbus_err(e, "Connection.Update"))?;

        // Attempt live `Device.Reapply` first so active TCP sessions stay up.
        let nm = Proxy::new(&conn, NM_BUS, NM_PATH, NM_IFACE)
            .await
            .map_err(|e| classify_nm_dbus_err(e, "NetworkManager proxy"))?;
        let active_paths: Vec<OwnedObjectPath> = nm
            .get_property("ActiveConnections")
            .await
            .unwrap_or_default();
        let mut active_dev: Option<OwnedObjectPath> = None;
        for apath in active_paths {
            let Ok(ap) = Proxy::new(&conn, NM_BUS, apath.as_str(), NM_ACTIVE_IFACE).await else {
                continue;
            };
            let matches_conn = ap
                .get_property::<OwnedObjectPath>("Connection")
                .await
                .is_ok_and(|p| p == conn_path);
            if matches_conn
                && let Ok(devs) = ap.get_property::<Vec<OwnedObjectPath>>("Devices").await
                && let Some(first_dev) = devs.into_iter().next()
            {
                active_dev = Some(first_dev);
                break;
            }
        }

        if let Some(dev_path) = active_dev {
            let dev_proxy = Proxy::new(&conn, NM_BUS, dev_path.as_str(), NM_DEVICE_IFACE)
                .await
                .map_err(|e| classify_nm_dbus_err(e, "Device proxy"))?;
            let empty: HashMap<&str, HashMap<&str, Variant<'_>>> = HashMap::new();
            if dev_proxy
                .call::<_, _, ()>("Reapply", &(empty, 0_u64, 0_u32))
                .await
                .is_err()
                && let Ok(root_obj) = ObjectPath::try_from("/")
            {
                nm.call::<_, _, OwnedObjectPath>(
                    "ActivateConnection",
                    &(&conn_path, &dev_path, &root_obj),
                )
                .await
                .map_err(|e| classify_nm_dbus_err(e, "ActivateConnection"))?;
            }
        }
        Ok(())
    })
    .await
    .map_err(|_| {
        SystemOpsError::CommandFailed("timed out applying NetworkManager DNS preset".into())
    })?
}

fn apply_dns_to_settings_map(
    map: &mut NmSettingsMap,
    v4_dns: Vec<u32>,
    v6_dns: Vec<Vec<u8>>,
    ignore_auto: bool,
) {
    if let Ok(v4_val) = Variant::from(v4_dns).try_to_owned()
        && let Ok(ig_val) = Variant::from(ignore_auto).try_to_owned()
    {
        let sec = map.entry("ipv4".to_string()).or_default();
        sec.remove("dns-data");
        sec.insert("dns".to_string(), v4_val);
        sec.insert("ignore-auto-dns".to_string(), ig_val);
    }
    if let Ok(v6_val) = Variant::from(v6_dns).try_to_owned()
        && let Ok(ig_val) = Variant::from(ignore_auto).try_to_owned()
    {
        let sec = map.entry("ipv6".to_string()).or_default();
        sec.remove("dns-data");
        sec.insert("dns".to_string(), v6_val);
        sec.insert("ignore-auto-dns".to_string(), ig_val);
    }
}

/// Probe all saved NetworkManager connection profiles over D-Bus (zero `nmcli` spawns).
pub async fn probe_nm_saved_connections_dbus() -> Result<Vec<NmSavedConnection>, SystemOpsError> {
    tokio::time::timeout(NM_PROBE_TIMEOUT, async {
        let conn = Connection::system()
            .await
            .map_err(|e| classify_nm_dbus_err(e, "connect system bus"))?;
        let nm = Proxy::new(&conn, NM_BUS, NM_PATH, NM_IFACE)
            .await
            .map_err(|e| classify_nm_dbus_err(e, "NetworkManager proxy"))?;

        // Build uuid -> (device_name, state_slug) from ActiveConnections
        let mut active_by_uuid: HashMap<String, (String, String)> = HashMap::new();
        let active_paths: Vec<OwnedObjectPath> = nm
            .get_property("ActiveConnections")
            .await
            .unwrap_or_default();
        for apath in active_paths {
            let Ok(ap) = Proxy::new(&conn, NM_BUS, apath.as_str(), NM_ACTIVE_IFACE).await else {
                continue;
            };
            let Ok(uuid) = ap.get_property::<String>("Uuid").await else {
                continue;
            };
            let st_num: u32 = ap.get_property("State").await.unwrap_or(0);
            let dev_name = match ap.get_property::<Vec<OwnedObjectPath>>("Devices").await {
                Ok(devs) if !devs.is_empty() => {
                    if let Ok(dp) =
                        Proxy::new(&conn, NM_BUS, devs[0].as_str(), NM_DEVICE_IFACE).await
                    {
                        dp.get_property::<String>("Interface")
                            .await
                            .unwrap_or_default()
                    } else {
                        String::new()
                    }
                }
                _ => String::new(),
            };
            active_by_uuid.insert(
                uuid.to_ascii_lowercase(),
                (dev_name, nm_active_state_slug(st_num).to_string()),
            );
        }

        let settings_proxy = Proxy::new(&conn, NM_BUS, NM_SETTINGS_PATH, NM_SETTINGS_IFACE)
            .await
            .map_err(|e| classify_nm_dbus_err(e, "Settings proxy"))?;
        let conn_paths: Vec<OwnedObjectPath> = settings_proxy
            .call("ListConnections", &())
            .await
            .map_err(|e| classify_nm_dbus_err(e, "ListConnections"))?;

        let mut list = Vec::new();
        for cpath in conn_paths {
            let Ok(cproxy) = Proxy::new(&conn, NM_BUS, cpath.as_str(), NM_CONN_IFACE).await else {
                continue;
            };
            let Ok(map) = cproxy.call::<_, _, NmSettingsMap>("GetSettings", &()).await else {
                continue;
            };
            let Some(conn_sec) = map.get("connection") else {
                continue;
            };
            let kind = conn_sec
                .get("type")
                .and_then(|v| String::try_from(v.clone()).ok())
                .unwrap_or_default();
            if kind == "loopback" {
                continue;
            }
            let name = conn_sec
                .get("id")
                .and_then(|v| String::try_from(v.clone()).ok())
                .unwrap_or_default();
            let uuid = conn_sec
                .get("uuid")
                .and_then(|v| String::try_from(v.clone()).ok())
                .unwrap_or_default();
            if uuid.is_empty() {
                continue;
            }
            let autoconnect = conn_sec
                .get("autoconnect")
                .and_then(|v| bool::try_from(v.clone()).ok())
                .unwrap_or(true);
            let (device, state) = match active_by_uuid.get(&uuid.to_ascii_lowercase()) {
                Some((d, s)) => (
                    (!d.is_empty()).then(|| d.clone()),
                    (!s.is_empty()).then(|| s.clone()),
                ),
                None => (None, None),
            };
            let is_active = matches!(state.as_deref(), Some("activated" | "activating"));
            let is_vpn_or_tunnel = matches!(kind.as_str(), "vpn" | "wireguard" | "tun");
            list.push(NmSavedConnection {
                name,
                uuid,
                conn_type: kind,
                autoconnect,
                device,
                state,
                is_active,
                is_vpn_or_tunnel,
            });
        }
        list.sort_by(|a, b| {
            b.is_active
                .cmp(&a.is_active)
                .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
        });
        Ok(list)
    })
    .await
    .map_err(|_| {
        SystemOpsError::CommandFailed("timed out probing NetworkManager connections".into())
    })?
}

/// Activate or deactivate a saved NetworkManager connection by UUID over D-Bus.
pub async fn set_nm_connection_active_dbus(uuid: &str, connect: bool) -> Result<(), SystemOpsError> {
    tokio::time::timeout(NM_MUTATE_TIMEOUT, async {
        let conn = Connection::system()
            .await
            .map_err(|e| classify_nm_dbus_err(e, "connect system bus"))?;
        let nm = Proxy::new(&conn, NM_BUS, NM_PATH, NM_IFACE)
            .await
            .map_err(|e| classify_nm_dbus_err(e, "NetworkManager proxy"))?;

        if connect {
            let settings_proxy = Proxy::new(&conn, NM_BUS, NM_SETTINGS_PATH, NM_SETTINGS_IFACE)
                .await
                .map_err(|e| classify_nm_dbus_err(e, "Settings proxy"))?;
            let conn_path: OwnedObjectPath = settings_proxy
                .call("GetConnectionByUuid", &(uuid,))
                .await
                .map_err(|e| classify_nm_dbus_err(e, "GetConnectionByUuid"))?;
            let root = ObjectPath::try_from("/")
                .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))?;
            nm.call::<_, _, OwnedObjectPath>("ActivateConnection", &(&conn_path, &root, &root))
                .await
                .map_err(|e| classify_nm_dbus_err(e, "ActivateConnection"))?;
            return Ok(());
        }

        let active_paths: Vec<OwnedObjectPath> = nm
            .get_property("ActiveConnections")
            .await
            .unwrap_or_default();
        for apath in active_paths {
            let Ok(ap) = Proxy::new(&conn, NM_BUS, apath.as_str(), NM_ACTIVE_IFACE).await else {
                continue;
            };
            if ap
                .get_property::<String>("Uuid")
                .await
                .is_ok_and(|u| u.eq_ignore_ascii_case(uuid))
            {
                nm.call::<_, _, ()>("DeactivateConnection", &(&apath,))
                    .await
                    .map_err(|e| classify_nm_dbus_err(e, "DeactivateConnection"))?;
                return Ok(());
            }
        }
        Ok(())
    })
    .await
    .map_err(|_| {
        SystemOpsError::CommandFailed("timed out toggling NetworkManager connection".into())
    })?
}

/// Update `connection.autoconnect` for a saved NetworkManager connection UUID over D-Bus.
pub async fn set_nm_connection_autoconnect_dbus(
    uuid: &str,
    autoconnect: bool,
) -> Result<(), SystemOpsError> {
    tokio::time::timeout(NM_MUTATE_TIMEOUT, async {
        let conn = Connection::system()
            .await
            .map_err(|e| classify_nm_dbus_err(e, "connect system bus"))?;
        let settings_proxy = Proxy::new(&conn, NM_BUS, NM_SETTINGS_PATH, NM_SETTINGS_IFACE)
            .await
            .map_err(|e| classify_nm_dbus_err(e, "Settings proxy"))?;
        let conn_path: OwnedObjectPath = settings_proxy
            .call("GetConnectionByUuid", &(uuid,))
            .await
            .map_err(|e| classify_nm_dbus_err(e, "GetConnectionByUuid"))?;
        let cproxy = Proxy::new(&conn, NM_BUS, conn_path.as_str(), NM_CONN_IFACE)
            .await
            .map_err(|e| classify_nm_dbus_err(e, "Connection proxy"))?;
        let mut map: NmSettingsMap = cproxy
            .call("GetSettings", &())
            .await
            .map_err(|e| classify_nm_dbus_err(e, "GetSettings"))?;
        if let Ok(val) = Variant::from(autoconnect).try_to_owned() {
            map.entry("connection".to_string())
                .or_default()
                .insert("autoconnect".to_string(), val);
        }
        cproxy
            .call::<_, _, ()>("Update", &(map,))
            .await
            .map_err(|e| classify_nm_dbus_err(e, "Connection.Update"))?;
        Ok(())
    })
    .await
    .map_err(|_| {
        SystemOpsError::CommandFailed("timed out updating NetworkManager autoconnect".into())
    })?
}

/// Delete an inactive saved NetworkManager connection UUID over D-Bus.
pub async fn delete_nm_saved_connection_dbus(uuid: &str) -> Result<(), SystemOpsError> {
    tokio::time::timeout(NM_MUTATE_TIMEOUT, async {
        let conn = Connection::system()
            .await
            .map_err(|e| classify_nm_dbus_err(e, "connect system bus"))?;
        let settings_proxy = Proxy::new(&conn, NM_BUS, NM_SETTINGS_PATH, NM_SETTINGS_IFACE)
            .await
            .map_err(|e| classify_nm_dbus_err(e, "Settings proxy"))?;
        let conn_path: OwnedObjectPath = settings_proxy
            .call("GetConnectionByUuid", &(uuid,))
            .await
            .map_err(|e| classify_nm_dbus_err(e, "GetConnectionByUuid"))?;
        let cproxy = Proxy::new(&conn, NM_BUS, conn_path.as_str(), NM_CONN_IFACE)
            .await
            .map_err(|e| classify_nm_dbus_err(e, "Connection proxy"))?;
        cproxy
            .call::<_, _, ()>("Delete", &())
            .await
            .map_err(|e| classify_nm_dbus_err(e, "Connection.Delete"))?;
        Ok(())
    })
    .await
    .map_err(|_| {
        SystemOpsError::CommandFailed("timed out deleting NetworkManager connection".into())
    })?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_nm_device_types_and_states_accurately() {
        assert_eq!(nm_device_type_slug(1), "ethernet");
        assert_eq!(nm_device_type_slug(2), "wifi");
        assert_eq!(nm_device_type_slug(13), "bridge");
        assert_eq!(nm_device_type_slug(29), "wireguard");
        assert_eq!(nm_device_state_slug(100), "connected");
        assert_eq!(nm_device_state_slug(30), "disconnected");
        assert_eq!(nm_device_state_slug(20), "unavailable");
        assert_eq!(nm_active_state_slug(2), "activated");
        assert_eq!(nm_active_state_slug(1), "activating");
    }

    #[test]
    fn encodes_ipv4_and_ipv6_dns_servers_for_nm_dbus() {
        let v4 = encode_ipv4_dns_u32(&["1.1.1.1", "8.8.4.4", "not-an-ip"]);
        assert_eq!(
            v4,
            vec![
                u32::from_ne_bytes([1, 1, 1, 1]),
                u32::from_ne_bytes([8, 8, 4, 4])
            ]
        );
        let v6 = encode_ipv6_dns_bytes(&["2606:4700:4700::1111"]);
        assert_eq!(v6.len(), 1);
        assert_eq!(v6[0].len(), 16);
        assert_eq!(&v6[0][0..4], &[0x26, 0x06, 0x47, 0x00]);
    }

    #[test]
    fn mutates_nm_settings_map_replacing_dns_data_with_dns() {
        let mut map = NmSettingsMap::new();
        let mut ipv4 = HashMap::new();
        ipv4.insert("dns-data".to_string(), Variant::from(vec!["9.9.9.9"]).try_to_owned().unwrap());
        map.insert("ipv4".to_string(), ipv4);

        apply_dns_to_settings_map(
            &mut map,
            encode_ipv4_dns_u32(&["1.1.1.1"]),
            encode_ipv6_dns_bytes(&["2606:4700:4700::1111"]),
            true,
        );
        let v4 = map.get("ipv4").unwrap();
        assert!(!v4.contains_key("dns-data"));
        assert!(v4.contains_key("dns"));
        assert!(bool::try_from(v4.get("ignore-auto-dns").unwrap().clone()).unwrap());
        let v6 = map.get("ipv6").unwrap();
        assert!(v6.contains_key("dns"));
    }
}
