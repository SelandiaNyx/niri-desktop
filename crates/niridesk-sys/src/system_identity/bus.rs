//! Fixed local endpoints for time and hostname identity. A caller can
//! request explicit activation, never specify a bus address, destination
//! or path. Bind to an owned root connection and reject ownership changes
//! while the user was deciding. Passive inspection never wakes a service.

use std::ffi::OsStr;
use zbus::{
    Proxy,
    fdo::DBusProxy,
    names::{BusName, OwnedUniqueName, WellKnownName},
    proxy::{Builder, CacheProperties},
};

const SYSTEM: &str = "unix:path=/run/dbus/system_bus_socket";

#[derive(Clone, Copy)]
pub(super) enum Endpoint {
    Time,
    Host,
}
impl Endpoint {
    fn name(self) -> &'static str {
        match self {
            Self::Time => "org.freedesktop.timedate1",
            Self::Host => "org.freedesktop.hostname1",
        }
    }
    fn path(self) -> &'static str {
        match self {
            Self::Time => "/org/freedesktop/timedate1",
            Self::Host => "/org/freedesktop/hostname1",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Activation {
    Passive,
    Requested,
}

fn local_bus(value: Option<&OsStr>) -> bool {
    value.is_none_or(|s| {
        matches!(
            s.to_str(),
            Some(
                "unix:path=/run/dbus/system_bus_socket"
                    | "unix:path=/var/run/dbus/system_bus_socket"
            )
        )
    })
}

pub(super) fn local_system() -> bool {
    local_bus(std::env::var_os("DBUS_SYSTEM_BUS_ADDRESS").as_deref())
}

trait Registry {
    async fn owner(&self) -> Result<Option<OwnedUniqueName>, ()>;
    async fn start(&self) -> Result<(), ()>;
    async fn uid(&self, name: &OwnedUniqueName) -> Result<u32, ()>;
}

struct Service<'a> {
    bus: DBusProxy<'a>,
    endpoint: Endpoint,
}

impl Registry for Service<'_> {
    async fn owner(&self) -> Result<Option<OwnedUniqueName>, ()> {
        let service = BusName::try_from(self.endpoint.name()).map_err(|_| ())?;
        if !self
            .bus
            .name_has_owner(service.clone())
            .await
            .map_err(|_| ())?
        {
            return Ok(None);
        }
        self.bus
            .get_name_owner(service)
            .await
            .map(Some)
            .map_err(|_| ())
    }
    async fn start(&self) -> Result<(), ()> {
        let service = WellKnownName::try_from(self.endpoint.name()).map_err(|_| ())?;
        self.bus
            .start_service_by_name(service, 0)
            .await
            .map(|_| ())
            .map_err(|_| ())
    }
    async fn uid(&self, name: &OwnedUniqueName) -> Result<u32, ()> {
        self.bus
            .get_connection_unix_user(name.into())
            .await
            .map_err(|_| ())
    }
}

async fn destination(registry: &impl Registry, mode: Activation) -> Result<OwnedUniqueName, ()> {
    let owner = match registry.owner().await? {
        Some(name) => name,
        None if mode == Activation::Requested => {
            registry.start().await?;
            registry.owner().await?.ok_or(())?
        }
        None => return Err(()),
    };
    if registry.uid(&owner).await? != 0 || registry.owner().await?.as_ref() != Some(&owner) {
        return Err(());
    }
    Ok(owner)
}

pub(super) async fn bind(endpoint: Endpoint, mode: Activation) -> Result<Proxy<'static>, ()> {
    if !local_system() {
        return Err(());
    }
    // Do not let Connection::system() look up the environment again between
    // validation and connection. Use the canonical socket for both aliases.
    let conn = zbus::connection::Builder::address(SYSTEM)
        .build()
        .await
        .map_err(|_| ())?;
    let bus = DBusProxy::new(&conn).await.map_err(|_| ())?;
    let owner = destination(&Service { bus, endpoint }, mode).await?;
    Builder::<Proxy<'static>>::new(&conn)
        .destination(owner)
        .interface(endpoint.name())
        .path(endpoint.path())
        .cache_properties(CacheProperties::No)
        .build()
        .await
        .map_err(|_| ())
}

pub(super) async fn current(endpoint: Endpoint, client: &Proxy<'_>) -> Result<(), ()> {
    let bus = DBusProxy::new(client.connection()).await.map_err(|_| ())?;
    let owner = destination(&Service { bus, endpoint }, Activation::Passive).await?;
    if owner.as_str() != client.destination().as_str() {
        return Err(());
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[derive(Default)]
    struct Fake {
        online: Cell<bool>,
        starts: Cell<u8>,
        uid: u32,
        changed: Cell<bool>,
    }

    impl Registry for Fake {
        async fn owner(&self) -> Result<Option<OwnedUniqueName>, ()> {
            Ok(self.online.get().then(|| {
                OwnedUniqueName::try_from(if self.changed.get() { ":1.3" } else { ":1.2" }).unwrap()
            }))
        }
        async fn start(&self) -> Result<(), ()> {
            self.starts.set(self.starts.get() + 1);
            self.online.set(true);
            Ok(())
        }
        async fn uid(&self, _: &OwnedUniqueName) -> Result<u32, ()> {
            if self.uid == u32::MAX {
                self.changed.set(true);
                return Ok(0);
            }
            Ok(self.uid)
        }
    }

    #[tokio::test]
    async fn passive_status_never_starts_a_service_and_explicit_read_starts_once() {
        let bus = Fake::default();
        assert!(destination(&bus, Activation::Passive).await.is_err());
        assert_eq!(bus.starts.get(), 0);
        assert_eq!(
            destination(&bus, Activation::Requested)
                .await
                .unwrap()
                .as_str(),
            ":1.2"
        );
        assert!(destination(&bus, Activation::Passive).await.is_ok());
        assert_eq!(bus.starts.get(), 1);
    }

    #[tokio::test]
    async fn non_root_changed_owner_and_redirected_buses_are_rejected() {
        for uid in [1000, u32::MAX] {
            let bus = Fake {
                uid,
                online: Cell::new(true),
                ..Fake::default()
            };
            assert!(destination(&bus, Activation::Requested).await.is_err());
            assert_eq!(bus.starts.get(), 0);
        }
        assert!(local_bus(None));
        assert!(local_bus(Some(OsStr::new(
            "unix:path=/run/dbus/system_bus_socket"
        ))));
        for name in [
            "tcp:host=fake",
            "unixexec:path=untrusted",
            "unix:path=/other",
        ] {
            assert!(!local_bus(Some(OsStr::new(name))));
        }
    }
}
