//! Common NetworkManager authority for saved profiles, device status and DNS.
//! Bind the bus instance and root-owned unique name. A query must never
//! auto-start NM. All writes use a single gate, including DNS and undo.

use super::types_and_encode::{NM_BUS, NM_IFACE, NM_PATH, NmSettingsMap};
use crate::dbus_services::passive::Service;
use std::collections::HashMap;
use zbus::{Connection, fdo::DBusProxy};

pub(super) static WRITER: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub(super) struct Server<'a> {
    pub(super) service: Service<'a>,
    pub(super) id: String,
    pub(super) owner: String,
}

impl<'a> Server<'a> {
    pub(super) async fn open(connection: &'a Connection) -> Result<Self, ()> {
        let service = Service::existing(connection, NM_BUS)
            .await
            .map_err(|_| ())?;
        let bus = DBusProxy::new(connection).await.map_err(|_| ())?;
        let id = bus.get_id().await.map_err(|_| ())?.to_string();
        let owner = {
            let nm = service.proxy(NM_PATH, NM_IFACE).await.map_err(|_| ())?;
            let uid = bus
                .get_connection_unix_user(nm.destination().clone())
                .await
                .map_err(|_| ())?;
            if uid != 0 {
                return Err(());
            }
            nm.destination().to_string()
        };
        Ok(Self { service, id, owner })
    }
}

pub(super) fn version_at_least(raw: &str, required: u32) -> bool {
    let mut parts = raw.split('.');
    let major = parts.next().and_then(|v| v.parse::<u32>().ok());
    let minor = parts.next().and_then(|v| v.parse::<u32>().ok());
    matches!((major,minor),(Some(1),Some(v)) if v>=required)
}

pub(super) fn allowed(rights: &HashMap<String, String>, saved: Option<&NmSettingsMap>) -> bool {
    let permitted = |key: &str| matches!(rights.get(key).map(String::as_str), Some("yes" | "auth"));
    let Some(map) = saved else {
        return permitted("org.freedesktop.NetworkManager.network-control");
    };
    // Mirror NM's get_update_modify_permission. A single-field patch cannot
    // change the ACL, so both permission lists must have the same size.
    // A shared profile must never borrow the permission for a private one.
    let Some(connection) = map.get("connection") else {
        return false;
    };
    let count = if let Some(raw) = connection.get("permissions") {
        let Some(users) = raw
            .try_clone()
            .ok()
            .and_then(|v| Vec::<String>::try_from(v).ok())
        else {
            return false;
        };
        if users.len() > 512
            || users.iter().any(|s| {
                let Some(name) = s.strip_prefix("user:") else {
                    return true;
                };
                let name = name.strip_suffix(':').unwrap_or(name);
                name.is_empty() || name.contains(':') || name.chars().any(char::is_control)
            })
        {
            return false;
        }
        users.len()
    } else {
        0
    };
    if count == 1 {
        permitted("org.freedesktop.NetworkManager.settings.modify.own")
    } else {
        permitted("org.freedesktop.NetworkManager.settings.modify.system")
    }
}

pub(super) fn matches_path(path: &str, kind: &str) -> bool {
    let Some(tail) = path
        .strip_prefix(NM_PATH)
        .and_then(|s| s.strip_prefix('/'))
        .and_then(|s| s.strip_prefix(kind))
        .and_then(|s| s.strip_prefix('/'))
    else {
        return false;
    };
    !tail.is_empty() && tail.len() <= 32 && tail.bytes().all(|b| b.is_ascii_digit())
}

pub(super) fn uuid_valid(uuid: &str) -> bool {
    uuid.len() == 36
        && uuid.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}
