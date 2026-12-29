//! Explicit, passive systemd verification. GetUnit does not load a unit.
//! Never contact org.bluez, enumerate other units or request Properties.GetAll.
//! Credentials, private unit environments and daemon arguments are never
//! forwarded to the UI. Any unavailable check leaves this feature read-only.

use crate::dbus_services::passive;
use niridesk_config::bluez::{Service, UNIT, VENDOR, standard_search};
use std::time::Duration;
use zbus::{
    OwnedObjectPath, OwnedVariant, Proxy, fdo::DBusProxy, names::BusName, proxy::MethodFlags,
};

const MANAGER: &str = "org.freedesktop.systemd1";
const MANAGER_PATH: &str = "/org/freedesktop/systemd1";
const MANAGER_IFACE: &str = "org.freedesktop.systemd1.Manager";
const UNIT_IFACE: &str = "org.freedesktop.systemd1.Unit";
const SERVICE_IFACE: &str = "org.freedesktop.systemd1.Service";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const CALL: MethodFlags = MethodFlags::NO_AUTO_START;

// org.freedesktop.systemd1.Service.ExecStart has wire type a(sasbttttuii).
type Command = (String, Vec<String>, bool, u64, u64, u64, u64, u32, i32, i32);

struct Unit {
    name: String,
    loaded: String,
    active: String,
    fragment: String,
    overrides: Vec<String>,
    reload: bool,
    main: u32,
    start: Vec<Command>,
}

fn matches(expected: &Service, unit: Option<&Unit>) -> bool {
    let Some(unit) = unit else {
        return expected.pid.is_none();
    };
    let [command] = unit.start.as_slice() else {
        return false;
    };
    unit.name == UNIT
        && unit.loaded == "loaded"
        && unit.fragment == VENDOR
        && unit.overrides.is_empty()
        && !unit.reload
        && command.0 == expected.command
        && command.1 == [expected.command]
        && !command.2
        && match expected.pid {
            None => unit.active == "inactive" && unit.main == 0,
            Some(pid) => unit.active == "active" && unit.main == pid,
        }
}

async fn property<T: TryFrom<OwnedVariant>>(
    proxy: &Proxy<'_>,
    interface: &'static str,
    name: &'static str,
) -> Result<T, ()> {
    let value: OwnedVariant = proxy
        .call_with_flags("Get", CALL, &(interface, name))
        .await
        .map_err(|_| ())?
        .ok_or(())?;
    T::try_from(value).map_err(|_| ())
}

async fn loaded(manager: &passive::Service<'_>) -> Result<Option<Unit>, ()> {
    let props = manager
        .proxy(MANAGER_PATH, PROPERTIES)
        .await
        .map_err(|_| ())?;
    let dirs: Vec<String> = property(&props, MANAGER_IFACE, "UnitPath").await?;
    if !standard_search(&dirs) {
        return Err(());
    }
    let proxy = manager
        .proxy(MANAGER_PATH, MANAGER_IFACE)
        .await
        .map_err(|_| ())?;
    let path: OwnedObjectPath = match proxy.call_with_flags("GetUnit", CALL, &(UNIT,)).await {
        Ok(Some(path)) => path,
        Err(zbus::Error::MethodError(name, _, _))
            if name.as_str() == "org.freedesktop.systemd1.NoSuchUnit" =>
        {
            return Ok(None);
        }
        _ => return Err(()),
    };
    let p = manager
        .proxy(path.as_str(), PROPERTIES)
        .await
        .map_err(|_| ())?;
    Ok(Some(Unit {
        name: property(&p, UNIT_IFACE, "Id").await?,
        loaded: property(&p, UNIT_IFACE, "LoadState").await?,
        active: property(&p, UNIT_IFACE, "ActiveState").await?,
        fragment: property(&p, UNIT_IFACE, "FragmentPath").await?,
        overrides: property(&p, UNIT_IFACE, "DropInPaths").await?,
        main: property(&p, SERVICE_IFACE, "MainPID").await?,
        start: property(&p, SERVICE_IFACE, "ExecStart").await?,
        reload: property(&p, UNIT_IFACE, "NeedDaemonReload").await?,
    }))
}

async fn owner(
    bus: &DBusProxy<'_>,
    name: &'static str,
    pid: Option<u32>,
) -> Result<Option<String>, ()> {
    let name = BusName::try_from(name).map_err(|_| ())?;
    if !bus.name_has_owner(name.clone()).await.map_err(|_| ())? {
        return if pid.is_none() { Ok(None) } else { Err(()) };
    }
    let owner = bus.get_name_owner(name).await.map_err(|_| ())?;
    if bus
        .get_connection_unix_user((&owner).into())
        .await
        .map_err(|_| ())?
        != 0
        || Some(
            bus.get_connection_unix_process_id((&owner).into())
                .await
                .map_err(|_| ())?,
        ) != pid
    {
        return Err(());
    }
    Ok(Some(owner.to_string()))
}

async fn inspect(expected: &Service) -> Result<(), ()> {
    let conn = passive::connect_local().await.map_err(|_| ())?;
    let bus = DBusProxy::new(&conn).await.map_err(|_| ())?;
    let init = owner(&bus, MANAGER, Some(1)).await?;
    let daemon = owner(&bus, "org.bluez", expected.pid).await?;
    let manager = passive::Service::existing(&conn, MANAGER)
        .await
        .map_err(|_| ())?;
    let unit = loaded(&manager).await?;
    manager.verify().await.map_err(|_| ())?;
    if !matches(expected, unit.as_ref())
        || init != owner(&bus, MANAGER, Some(1)).await?
        || daemon != owner(&bus, "org.bluez", expected.pid).await?
    {
        return Err(());
    }
    Ok(())
}

pub(super) async fn verified(expected: &Service) -> bool {
    matches!(
        tokio::time::timeout(Duration::from_secs(3), inspect(expected)).await,
        Ok(Ok(()))
    )
}

#[cfg(test)]
mod tests;
