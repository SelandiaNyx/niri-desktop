//! Validated NetworkManager D-Bus mutation operations (DNS reapply, activation, autoconnect,
//! and active-guarded deletion).

use std::collections::HashMap;

use zbus::{Connection, ObjectPath, OwnedObjectPath, Proxy, Variant};

use super::types_and_encode::{
    MAX_NM_ACTIVE_CONNECTIONS, MAX_NM_SAVED_CONNECTIONS, NM_ACTIVE_IFACE, NM_BUS, NM_CONN_IFACE,
    NM_DEVICE_IFACE, NM_IFACE, NM_MUTATE_TIMEOUT, NM_PATH, NM_SETTINGS_IFACE, NM_SETTINGS_PATH,
    NmSettingsMap, apply_dns_to_settings_map, classify_nm_dbus_err, encode_ipv4_dns_u32,
    encode_ipv6_dns_bytes, is_uuid_or_path_active, validate_nm_connection_name_dbus,
    validate_nm_uuid,
};
use crate::net_control::DnsPreset;
use crate::system_ops::SystemOpsError;

/// Apply IPv4/IPv6 DNS preset to a NetworkManager connection by ID and reapply live on its device.
pub async fn apply_nm_connection_dns_dbus(
    connection_name: &str,
    preset: DnsPreset,
) -> Result<(), SystemOpsError> {
    let clean_name = validate_nm_connection_name_dbus(connection_name)?;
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
        for cpath in conn_paths.into_iter().take(MAX_NM_SAVED_CONNECTIONS) {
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
                .is_some_and(|id| id == clean_name);
            if id_match {
                target = Some((cpath, map));
                break;
            }
        }
        let Some((conn_path, mut map)) = target else {
            return Err(SystemOpsError::Validation(format!(
                "NetworkManager connection '{clean_name}' not found"
            )));
        };

        let v4_dns = encode_ipv4_dns_u32(preset.ipv4_servers());
        let v6_dns = encode_ipv6_dns_bytes(preset.ipv6_servers());
        apply_dns_to_settings_map(&mut map, v4_dns, v6_dns);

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
        for apath in active_paths.into_iter().take(MAX_NM_ACTIVE_CONNECTIONS) {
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

/// Activate or deactivate a saved NetworkManager connection by UUID over D-Bus.
pub async fn set_nm_connection_active_dbus(
    uuid: &str,
    connect: bool,
) -> Result<(), SystemOpsError> {
    let clean_uuid = validate_nm_uuid(uuid)?;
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
                .call("GetConnectionByUuid", &(clean_uuid,))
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
        for apath in active_paths.into_iter().take(MAX_NM_ACTIVE_CONNECTIONS) {
            let Ok(ap) = Proxy::new(&conn, NM_BUS, apath.as_str(), NM_ACTIVE_IFACE).await else {
                continue;
            };
            if ap
                .get_property::<String>("Uuid")
                .await
                .is_ok_and(|u| u.eq_ignore_ascii_case(clean_uuid))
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
    let clean_uuid = validate_nm_uuid(uuid)?;
    tokio::time::timeout(NM_MUTATE_TIMEOUT, async {
        let conn = Connection::system()
            .await
            .map_err(|e| classify_nm_dbus_err(e, "connect system bus"))?;
        let settings_proxy = Proxy::new(&conn, NM_BUS, NM_SETTINGS_PATH, NM_SETTINGS_IFACE)
            .await
            .map_err(|e| classify_nm_dbus_err(e, "Settings proxy"))?;
        let conn_path: OwnedObjectPath = settings_proxy
            .call("GetConnectionByUuid", &(clean_uuid,))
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
    let clean_uuid = validate_nm_uuid(uuid)?;
    tokio::time::timeout(NM_MUTATE_TIMEOUT, async {
        let conn = Connection::system()
            .await
            .map_err(|e| classify_nm_dbus_err(e, "connect system bus"))?;
        let settings_proxy = Proxy::new(&conn, NM_BUS, NM_SETTINGS_PATH, NM_SETTINGS_IFACE)
            .await
            .map_err(|e| classify_nm_dbus_err(e, "Settings proxy"))?;
        let conn_path: OwnedObjectPath = settings_proxy
            .call("GetConnectionByUuid", &(clean_uuid,))
            .await
            .map_err(|e| classify_nm_dbus_err(e, "GetConnectionByUuid"))?;

        // Refuse to delete active connections so users cannot silently sever their live uplink.
        let nm = Proxy::new(&conn, NM_BUS, NM_PATH, NM_IFACE)
            .await
            .map_err(|e| classify_nm_dbus_err(e, "NetworkManager proxy"))?;
        let active_paths: Vec<OwnedObjectPath> = nm
            .get_property("ActiveConnections")
            .await
            .unwrap_or_default();
        let mut active_entries: Vec<(String, OwnedObjectPath)> = Vec::new();
        for apath in active_paths.into_iter().take(MAX_NM_ACTIVE_CONNECTIONS) {
            let Ok(ap) = Proxy::new(&conn, NM_BUS, apath.as_str(), NM_ACTIVE_IFACE).await else {
                continue;
            };
            let active_uuid = ap.get_property::<String>("Uuid").await.unwrap_or_default();
            let active_conn = ap
                .get_property::<OwnedObjectPath>("Connection")
                .await
                .unwrap_or_else(|_| OwnedObjectPath::default());
            active_entries.push((active_uuid, active_conn));
        }
        if is_uuid_or_path_active(&active_entries, clean_uuid, &conn_path) {
            return Err(SystemOpsError::Validation(format!(
                "refusing to delete active NetworkManager connection '{clean_uuid}'"
            )));
        }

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
