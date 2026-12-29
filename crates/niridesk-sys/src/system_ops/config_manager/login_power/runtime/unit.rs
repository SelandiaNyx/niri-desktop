//! Optional association of the login1 owner with a loaded systemd-logind
//! service. A different implementation can export the same interface.
//! Query only the existing unit and its public identity fields. No activation,
//! unit loading, enumeration, argument/environment or hardware inspection.

use super::{Connection, DBusProxy, MethodFlags, OwnedVariant, Proxy, passive};
use zbus::OwnedObjectPath;

const INIT: &str = "org.freedesktop.systemd1";
const MANAGER: &str = "org.freedesktop.systemd1.Manager";
const OBJECT: &str = "/org/freedesktop/systemd1";
const UNIT: &str = "org.freedesktop.systemd1.Unit";
const SERVICE: &str = "org.freedesktop.systemd1.Service";
const NAME: &str = "systemd-logind.service";
const FRAGMENT: &str = "/usr/lib/systemd/system/systemd-logind.service";

async fn property<T: TryFrom<OwnedVariant>>(
    proxy: &Proxy<'_>,
    interface: &str,
    key: &str,
) -> Option<T> {
    let v: OwnedVariant = proxy
        .call_with_flags("Get", MethodFlags::NO_AUTO_START, &(interface, key))
        .await
        .ok()??;
    T::try_from(v).ok()
}

pub(super) async fn verified(
    connection: &Connection,
    bus: &DBusProxy<'_>,
    owner: &Proxy<'_>,
) -> bool {
    let Some(pid) = bus
        .get_connection_unix_process_id(owner.destination().clone())
        .await
        .ok()
    else {
        return false;
    };
    association(connection, bus, INIT, 0, 1, pid).await == Some(true)
}

pub(super) async fn association(
    connection: &Connection,
    bus: &DBusProxy<'_>,
    name: &'static str,
    uid: u32,
    init: u32,
    pid: u32,
) -> Option<bool> {
    let service = passive::Service::existing(connection, name).await.ok()?;
    let manager = service.proxy(OBJECT, MANAGER).await.ok()?;
    let destination = manager.destination().clone();
    if bus
        .get_connection_unix_user(destination.clone())
        .await
        .ok()?
        != uid
        || bus.get_connection_unix_process_id(destination).await.ok()? != init
        || pid == 0
    {
        return None;
    }
    // GetUnit fails if the unit is absent. LoadUnit would change state.
    let path: OwnedObjectPath = manager
        .call_with_flags("GetUnit", MethodFlags::NO_AUTO_START, &(NAME,))
        .await
        .ok()??;
    let properties = service
        .proxy(path.as_str(), "org.freedesktop.DBus.Properties")
        .await
        .ok()?;
    let matches = property::<String>(&properties, UNIT, "Id").await? == NAME
        && property::<String>(&properties, UNIT, "LoadState").await? == "loaded"
        && property::<String>(&properties, UNIT, "ActiveState").await? == "active"
        && property::<String>(&properties, UNIT, "FragmentPath").await? == FRAGMENT
        && property::<Vec<String>>(&properties, UNIT, "DropInPaths")
            .await?
            .is_empty()
        && !property::<bool>(&properties, UNIT, "NeedDaemonReload").await?
        && property::<u32>(&properties, SERVICE, "MainPID").await? == pid;
    service.verify().await.ok()?;
    Some(matches)
}
