//! NetworkManager profile activation, autoconnect and guarded deletion.
//! DNS has a separate versioned operation that cannot activate a device.

use zbus::{Connection, ObjectPath, OwnedObjectPath, Proxy, Variant};

use super::types_and_encode::{
    MAX_NM_ACTIVE_CONNECTIONS, NM_ACTIVE_IFACE, NM_BUS, NM_CONN_IFACE,
    NM_IFACE, NM_MUTATE_TIMEOUT, NM_PATH, NM_SETTINGS_IFACE, NM_SETTINGS_PATH,
    NmSettingsMap, classify_nm_dbus_err, is_uuid_or_path_active, validate_nm_uuid,
};
use crate::system_ops::SystemOpsError;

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
