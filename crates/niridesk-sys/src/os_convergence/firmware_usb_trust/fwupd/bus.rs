//! Only the local system bus may identify the fwupd service. Inspecting
//! the names of absent services does not activate them. All device requests
//! use NO_AUTO_START, a unique destination, and no implicit property cache.

use super::{Fields, FwupdStatus, Provider, Query, Reply, State, inspect};
use zbus::{
    Connection, Proxy,
    fdo::DBusProxy,
    names::{BusName, WellKnownName},
    proxy::{Builder, CacheProperties, MethodFlags},
};

const SERVICE: &str = "org.freedesktop.fwupd";
const NO_RELEASES: &str = "org.freedesktop.fwupd.NothingToDo";

struct Bus<'a> {
    connection: &'a Connection,
    bus: DBusProxy<'a>,
}

impl Bus<'_> {
    async fn proxy<'a>(&'a self, owner: &'a str) -> Reply<Proxy<'a>> {
        let unique = BusName::try_from(owner).map_err(|_| State::Changed)?;
        if !matches!(unique, BusName::Unique(_)) {
            return Err(State::Changed);
        }
        Builder::<Proxy<'a>>::new(self.connection)
            .destination(unique)
            .interface(SERVICE)
            .path("/")
            .cache_properties(CacheProperties::No)
            .build()
            .await
            .map_err(|_| State::QueryFailed)
    }
}

impl Provider for Bus<'_> {
    async fn owner(&self) -> Reply<Option<String>> {
        let name = BusName::try_from(SERVICE).map_err(|_| State::Unavailable)?;
        if !self
            .bus
            .name_has_owner(name.clone())
            .await
            .map_err(|_| State::Unavailable)?
        {
            return Ok(None);
        }
        let owner = self
            .bus
            .get_name_owner(name)
            .await
            .map_err(|_| State::Changed)?;
        let unique = BusName::try_from(owner.as_str()).map_err(|_| State::Changed)?;
        if self
            .bus
            .get_connection_unix_user(unique)
            .await
            .map_err(|_| State::Changed)?
            != 0
        {
            return Err(State::Unavailable);
        }
        Ok(Some(owner.to_string()))
    }

    async fn activatable(&self) -> Reply<bool> {
        self.bus
            .list_activatable_names()
            .await
            .map(|names| names.iter().any(|name| name.as_str() == SERVICE))
            .map_err(|_| State::Unavailable)
    }

    async fn start(&self) -> Reply<()> {
        let name = WellKnownName::try_from(SERVICE).map_err(|_| State::Unavailable)?;
        self.bus
            .start_service_by_name(name, 0)
            .await
            .map(|_| ())
            .map_err(|_| State::QueryFailed)
    }

    async fn devices(&self, owner: &str) -> Reply<Vec<Fields>> {
        self.proxy(owner)
            .await?
            .call_with_flags("GetDevices", MethodFlags::NO_AUTO_START, &())
            .await
            .map_err(|_| State::QueryFailed)?
            .ok_or(State::QueryFailed)
    }

    async fn upgrades(&self, owner: &str, device: &str) -> Reply<Vec<Fields>> {
        let result = self
            .proxy(owner)
            .await?
            .call_with_flags("GetUpgrades", MethodFlags::NO_AUTO_START, &(device,))
            .await;
        match result {
            Ok(Some(rows)) => Ok(rows),
            // fwupd uses this for ineligible devices, pending reboots and
            // devices with no release. It does not certify "up to date".
            Err(zbus::Error::MethodError(name, _, _)) if name.as_str() == NO_RELEASES => {
                Ok(Vec::new())
            }
            _ => Err(State::QueryFailed),
        }
    }
}

pub(super) async fn run(mode: Query) -> Reply<FwupdStatus> {
    // Do not allow caller-provided remote, autolaunch or executable bus
    // transports. The local system bus has the platform service policy.
    if let Some(address) = std::env::var_os("DBUS_SYSTEM_BUS_ADDRESS")
        && !matches!(
            address.to_str(),
            Some(
                "unix:path=/run/dbus/system_bus_socket"
                    | "unix:path=/var/run/dbus/system_bus_socket"
            )
        )
    {
        return Err(State::Unavailable);
    }
    let connection = Connection::system().await.map_err(|_| State::Unavailable)?;
    let bus = DBusProxy::new(&connection)
        .await
        .map_err(|_| State::Unavailable)?;
    inspect(
        &Bus {
            connection: &connection,
            bus,
        },
        mode,
    )
    .await
}
