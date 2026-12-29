//! Passive battery reads use only an already running system-bus service.
//! Resolve the well-known name through the bus daemon, address every call to
//! that unique connection, and discard results when ownership changes.
//! No activation, signal subscription, property cache, or privileged command.

use super::DbusServiceError;
use zbus::{
    Connection, Proxy,
    fdo::DBusProxy,
    names::BusName,
    proxy::{Builder, CacheProperties},
};

fn rejected() -> DbusServiceError {
    DbusServiceError::Rejected("Peripheral service unavailable or changed".into())
}

fn local_address(address: Option<&std::ffi::OsStr>) -> bool {
    address.is_none_or(|value| {
        matches!(
            value.to_str(),
            Some(
                "unix:path=/run/dbus/system_bus_socket"
                    | "unix:path=/var/run/dbus/system_bus_socket"
            )
        )
    })
}

pub(crate) async fn connect_local() -> Result<Connection, DbusServiceError> {
    if !local_address(std::env::var_os("DBUS_SYSTEM_BUS_ADDRESS").as_deref()) {
        return Err(rejected());
    }
    Ok(Connection::system().await?)
}

pub(crate) struct Service<'a> {
    connection: &'a Connection,
    bus: DBusProxy<'a>,
    name: BusName<'static>,
    owner: String,
}

impl<'a> Service<'a> {
    pub(crate) async fn existing(
        connection: &'a Connection,
        name: &'static str,
    ) -> Result<Self, DbusServiceError> {
        let name = BusName::try_from(name).map_err(|_| rejected())?;
        let bus = DBusProxy::new(connection).await?;
        // GetNameOwner fails when unowned. Unlike calling an activatable
        // destination, this query cannot launch the service.
        let owner = bus.get_name_owner(name.clone()).await?.to_string();
        Ok(Self {
            connection,
            bus,
            name,
            owner,
        })
    }

    pub(crate) async fn proxy<'p>(
        &'p self,
        path: &'p str,
        interface: &'static str,
    ) -> Result<Proxy<'p>, DbusServiceError> {
        let owner = BusName::try_from(self.owner.as_str()).map_err(|_| rejected())?;
        if !matches!(owner, BusName::Unique(_)) {
            return Err(rejected());
        }
        Ok(Builder::<Proxy<'p>>::new(self.connection)
            .destination(owner)
            .path(path)
            .interface(interface)
            .cache_properties(CacheProperties::No)
            .build()
            .await?)
    }

    pub(crate) async fn verify(&self) -> Result<(), DbusServiceError> {
        if self.bus.get_name_owner(self.name.clone()).await?.as_str() != self.owner {
            return Err(rejected());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_local_system_bus_paths() {
        assert!(local_address(None));
        assert!(local_address(Some(
            "unix:path=/run/dbus/system_bus_socket".as_ref()
        )));
        for value in [
            "",
            "autolaunch:",
            "unixexec:path=/bin/false",
            "tcp:host=localhost",
            "unix:path=/tmp/test",
            "unix:path=/run/dbus/system_bus_socket;autolaunch:",
        ] {
            assert!(!local_address(Some(value.as_ref())));
        }
    }

    // Run under an isolated dbus-run-session with only synthetic service names.
    // The opt-in guard avoids touching the desktop bus on developer machines.
    #[tokio::test]
    #[ignore = "requires an isolated D-Bus session and NIRIDESK_PRIVATE_PERIPHERAL_TEST=1"]
    async fn private_peripheral_owner_is_pinned_across_replacement() {
        assert_eq!(
            std::env::var("NIRIDESK_PRIVATE_PERIPHERAL_TEST").as_deref(),
            Ok("1")
        );
        const FIXTURE: &str = "org.niridesk.PrivatePeripheralFixture";
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            let client = Connection::session().await.unwrap();
            assert!(Service::existing(&client, FIXTURE).await.is_err());
            let owner = Connection::session().await.unwrap();
            owner.request_name(FIXTURE).await.unwrap();
            let service = Service::existing(&client, FIXTURE).await.unwrap();
            let proxy = service
                .proxy("/", "org.freedesktop.DBus.Peer")
                .await
                .unwrap();
            assert!(matches!(proxy.destination(), BusName::Unique(_)));
            service.verify().await.unwrap();
            owner.release_name(FIXTURE).await.unwrap();
            assert!(service.verify().await.is_err());
            let replacement = Connection::session().await.unwrap();
            replacement.request_name(FIXTURE).await.unwrap();
            assert!(service.verify().await.is_err());
            let refreshed = Service::existing(&client, FIXTURE).await.unwrap();
            refreshed.verify().await.unwrap();
            assert_ne!(refreshed.owner, service.owner);
        })
        .await
        .unwrap();
    }
}
