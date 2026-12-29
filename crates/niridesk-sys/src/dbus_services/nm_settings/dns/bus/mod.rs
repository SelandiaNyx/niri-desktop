//! Passive NetworkManager client. Resolve the existing root-owned service
//! on the local system bus. Pin the bus ID and unique owner for reads and
//! writes. Cached properties and automatic service activation are excluded.

pub(super) mod profile;
mod update;

#[cfg(test)]
mod tests;

use super::super::types_and_encode::{
    MAX_NM_ACTIVE_CONNECTIONS, NM_ACTIVE_IFACE, NM_BUS, NM_DEVICE_IFACE, NM_IFACE, NM_PATH,
    validate_nm_connection_name_dbus,
};
use super::{DnsDevice, DnsIssue};
use crate::dbus_services::passive::{Service, connect_local};
use std::time::Duration;
use zbus::{Connection, OwnedObjectPath, Proxy, fdo::DBusProxy};

pub(super) const READ_TIMEOUT: Duration = Duration::from_secs(6);

pub(super) struct Broker<'a> {
    service: Service<'a>,
    id: String,
    owner: String,
}

fn denied<T>(_: T) -> DnsIssue {
    DnsIssue::Unavailable
}

pub(super) fn failure(err: zbus::Error) -> DnsIssue {
    if let zbus::Error::MethodError(name, _, _) = &err {
        let tail = name.as_str().rsplit('.').next();
        return match tail {
            Some("AccessDenied" | "PermissionDenied" | "NotAuthorized" | "AuthFailed") => {
                DnsIssue::Permission
            }
            Some("Cancelled" | "Canceled" | "UserCanceled" | "UserCancelled") => {
                DnsIssue::Cancelled
            }
            Some("UnknownMethod" | "UnknownProperty" | "NotSupported") => DnsIssue::Unsupported,
            Some("VersionIdMismatch" | "VersionMismatch" | "UnknownObject" | "NameHasNoOwner") => {
                DnsIssue::Changed
            }
            Some("Timeout" | "NoReply") => DnsIssue::Timeout,
            _ => DnsIssue::Failed,
        };
    }
    DnsIssue::Unavailable
}

pub(super) async fn connect() -> Result<Connection, DnsIssue> {
    connect_local().await.map_err(denied)
}

pub(super) async fn discover() -> Result<Vec<DnsDevice>, DnsIssue> {
    tokio::time::timeout(READ_TIMEOUT, async {
        let conn = connect().await?;
        Broker::open(&conn).await?.list().await
    })
    .await
    .map_err(|_| DnsIssue::Timeout)?
}

impl<'a> Broker<'a> {
    pub(super) async fn open(connection: &'a Connection) -> Result<Self, DnsIssue> {
        let service = Service::existing(connection, NM_BUS)
            .await
            .map_err(denied)?;
        let bus = DBusProxy::new(connection).await.map_err(denied)?;
        let id = bus.get_id().await.map_err(denied)?.to_string();
        let owner = {
            let nm = service.proxy(NM_PATH, NM_IFACE).await.map_err(denied)?;
            let uid = bus
                .get_connection_unix_user(nm.destination().clone())
                .await
                .map_err(denied)?;
            if uid != 0 {
                return Err(DnsIssue::Unavailable);
            }
            nm.destination().to_string()
        };
        Ok(Self { service, id, owner })
    }

    async fn proxy<'s>(
        &'s self,
        path: &'s str,
        iface: &'static str,
    ) -> Result<Proxy<'s>, DnsIssue> {
        self.service.proxy(path, iface).await.map_err(denied)
    }

    async fn active(&self, active: &str) -> Result<Option<DnsDevice>, DnsIssue> {
        let ap = self.proxy(active, NM_ACTIVE_IFACE).await?;
        let state: u32 = ap.get_property("State").await.map_err(failure)?;
        let kind: String = ap.get_property("Type").await.map_err(failure)?;
        let expected = match kind.as_str() {
            "802-3-ethernet" => 1,
            "802-11-wireless" => 2,
            _ => return Ok(None),
        };
        if state != 2 || ap.get_property::<bool>("Vpn").await.map_err(failure)? {
            return Ok(None);
        }
        let paths: Vec<OwnedObjectPath> = ap.get_property("Devices").await.map_err(failure)?;
        let [device] = paths.as_slice() else {
            return Ok(None);
        };
        let profile: OwnedObjectPath = ap.get_property("Connection").await.map_err(failure)?;
        let uuid: String = ap.get_property("Uuid").await.map_err(failure)?;
        let name: String = ap.get_property("Id").await.map_err(failure)?;
        if !matches_path(active, "ActiveConnection")
            || !matches_path(device.as_str(), "Devices")
            || !matches_path(profile.as_str(), "Settings")
            || !uuid_valid(&uuid)
            || validate_nm_connection_name_dbus(&name).ok() != Some(name.as_str())
        {
            return Err(DnsIssue::Ambiguous);
        }
        let dev = self.proxy(device.as_str(), NM_DEVICE_IFACE).await?;
        let current: OwnedObjectPath = dev
            .get_property("ActiveConnection")
            .await
            .map_err(failure)?;
        if current.as_str() != active
            || dev.get_property::<u32>("State").await.map_err(failure)? != 100
        {
            return Err(DnsIssue::Changed);
        }
        if !dev.get_property::<bool>("Managed").await.map_err(failure)?
            || dev
                .get_property::<u32>("DeviceType")
                .await
                .map_err(failure)?
                != expected
        {
            return Ok(None);
        }
        let interface: String = dev.get_property("Interface").await.map_err(failure)?;
        if interface.len() > 64
            || validate_nm_connection_name_dbus(&interface).ok() != Some(interface.as_str())
        {
            return Err(DnsIssue::Ambiguous);
        }
        Ok(Some(DnsDevice {
            bus: self.id.clone(),
            owner: self.owner.clone(),
            active: active.into(),
            profile: profile.to_string(),
            device: device.to_string(),
            interface,
            kind,
            uuid,
            name,
        }))
    }

    async fn list(&self) -> Result<Vec<DnsDevice>, DnsIssue> {
        let nm = self.proxy(NM_PATH, NM_IFACE).await?;
        let paths: Vec<OwnedObjectPath> = nm
            .get_property("ActiveConnections")
            .await
            .map_err(failure)?;
        if paths.len() > MAX_NM_ACTIVE_CONNECTIONS {
            return Err(DnsIssue::Ambiguous);
        }
        let mut devices = Vec::new();
        for path in &paths {
            if let Some(device) = self.active(path.as_str()).await? {
                devices.push(device);
            }
        }
        self.service.verify().await.map_err(|_| DnsIssue::Changed)?;
        unique(&devices)?;
        Ok(devices)
    }

    async fn selected(&self, device: &DnsDevice) -> Result<(), DnsIssue> {
        if device.bus != self.id
            || device.owner != self.owner
            || !self.list().await?.contains(device)
        {
            return Err(DnsIssue::Changed);
        }
        Ok(())
    }
}

pub(super) fn unique(devices: &[DnsDevice]) -> Result<(), DnsIssue> {
    for (index, device) in devices.iter().enumerate() {
        if devices[..index].iter().any(|other| {
            device.uuid.eq_ignore_ascii_case(&other.uuid)
                || device.profile == other.profile
                || device.device == other.device
                || device.active == other.active
                || device.interface == other.interface
        }) {
            return Err(DnsIssue::Ambiguous);
        }
    }
    Ok(())
}

fn matches_path(path: &str, kind: &str) -> bool {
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

fn uuid_valid(uuid: &str) -> bool {
    uuid.len() == 36
        && uuid.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}
