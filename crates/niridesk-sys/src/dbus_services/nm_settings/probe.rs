//! Read-only NetworkManager D-Bus device and saved connection probing.

use std::collections::HashMap;

use zbus::{Connection, OwnedObjectPath, OwnedVariant, Proxy};

use super::super::sanitize_display_text;
use super::types_and_encode::{
    MAX_NM_ACTIVE_CONNECTIONS, MAX_NM_CONN_NAME_CHARS, MAX_NM_DEVICES, MAX_NM_DNS_SERVERS,
    MAX_NM_FIELD_CHARS, MAX_NM_SAVED_CONNECTIONS, NM_ACTIVE_IFACE, NM_BUS, NM_CONN_IFACE,
    NM_DEVICE_IFACE, NM_IFACE, NM_IP4_IFACE, NM_IP6_IFACE, NM_PATH, NM_PROBE_TIMEOUT,
    NM_SETTINGS_IFACE, NM_SETTINGS_PATH, NmSettingsMap, classify_nm_dbus_err,
    extract_address_data, extract_nameserver_data, is_valid_obj_path, nm_active_state_slug,
    nm_device_state_slug, nm_device_type_slug,
};
use crate::net_advanced::NmSavedConnection;
use crate::net_control::NetworkInterfaceSummary;
use crate::system_ops::SystemOpsError;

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
        for dpath in dev_paths.into_iter().take(MAX_NM_DEVICES) {
            let Ok(dev) = Proxy::new(&conn, NM_BUS, dpath.as_str(), NM_DEVICE_IFACE).await else {
                continue;
            };
            let device = sanitize_display_text(
                &dev.get_property::<String>("Interface")
                    .await
                    .unwrap_or_default(),
                MAX_NM_FIELD_CHARS,
            );
            if device.is_empty() || device == "lo" {
                continue;
            }
            let dev_type: u32 = dev.get_property("DeviceType").await.unwrap_or(0);
            let state_num: u32 = dev.get_property("State").await.unwrap_or(0);
            let hw_addr = sanitize_display_text(
                &dev.get_property::<String>("HwAddress")
                    .await
                    .unwrap_or_default(),
                MAX_NM_FIELD_CHARS,
            );
            let mac = (!hw_addr.is_empty()).then_some(hw_addr);

            let connection = match dev.get_property::<OwnedObjectPath>("ActiveConnection").await {
                Ok(apath) if is_valid_obj_path(&apath) => {
                    if let Ok(ap) =
                        Proxy::new(&conn, NM_BUS, apath.as_str(), NM_ACTIVE_IFACE).await
                    {
                        sanitize_display_text(
                            &ap.get_property::<String>("Id").await.unwrap_or_default(),
                            MAX_NM_CONN_NAME_CHARS,
                        )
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
                if let Ok(gw) = ip4.get_property::<String>("Gateway").await {
                    let clean_gw = sanitize_display_text(&gw, MAX_NM_FIELD_CHARS);
                    if !clean_gw.is_empty() {
                        gateway = Some(clean_gw);
                    }
                }
                if let Ok(ns) = ip4
                    .get_property::<Vec<HashMap<String, OwnedVariant>>>("NameserverData")
                    .await
                {
                    for s in extract_nameserver_data(ns) {
                        if dns_servers.len() >= MAX_NM_DNS_SERVERS {
                            break;
                        }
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
                        if dns_servers.len() >= MAX_NM_DNS_SERVERS {
                            break;
                        }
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
        for apath in active_paths.into_iter().take(MAX_NM_ACTIVE_CONNECTIONS) {
            let Ok(ap) = Proxy::new(&conn, NM_BUS, apath.as_str(), NM_ACTIVE_IFACE).await else {
                continue;
            };
            let Ok(uuid) = ap.get_property::<String>("Uuid").await else {
                continue;
            };
            let uuid = sanitize_display_text(&uuid, MAX_NM_FIELD_CHARS);
            if uuid.is_empty() {
                continue;
            }
            let st_num: u32 = ap.get_property("State").await.unwrap_or(0);
            let dev_name = match ap.get_property::<Vec<OwnedObjectPath>>("Devices").await {
                Ok(devs) if !devs.is_empty() => {
                    if let Ok(dp) =
                        Proxy::new(&conn, NM_BUS, devs[0].as_str(), NM_DEVICE_IFACE).await
                    {
                        sanitize_display_text(
                            &dp.get_property::<String>("Interface")
                                .await
                                .unwrap_or_default(),
                            MAX_NM_FIELD_CHARS,
                        )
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
        for cpath in conn_paths.into_iter().take(MAX_NM_SAVED_CONNECTIONS) {
            let Ok(cproxy) = Proxy::new(&conn, NM_BUS, cpath.as_str(), NM_CONN_IFACE).await else {
                continue;
            };
            let Ok(map) = cproxy.call::<_, _, NmSettingsMap>("GetSettings", &()).await else {
                continue;
            };
            let Some(conn_sec) = map.get("connection") else {
                continue;
            };
            let kind = sanitize_display_text(
                &conn_sec
                    .get("type")
                    .and_then(|v| String::try_from(v.clone()).ok())
                    .unwrap_or_default(),
                MAX_NM_FIELD_CHARS,
            );
            if kind == "loopback" {
                continue;
            }
            let name = sanitize_display_text(
                &conn_sec
                    .get("id")
                    .and_then(|v| String::try_from(v.clone()).ok())
                    .unwrap_or_default(),
                MAX_NM_CONN_NAME_CHARS,
            );
            let uuid = sanitize_display_text(
                &conn_sec
                    .get("uuid")
                    .and_then(|v| String::try_from(v.clone()).ok())
                    .unwrap_or_default(),
                MAX_NM_FIELD_CHARS,
            );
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
