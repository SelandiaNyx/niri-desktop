//! Local systemd timedated endpoint shared by host timezone and network time.
//! Opening an identity card must not start an absent service. Only explicit
//! user requests can activate it. Pin a root-owned unique destination before
//! any property read or Polkit-backed call, never a cached well-known name.

use std::ffi::OsStr;
use std::time::Duration;

use zbus::{
    Connection, Proxy,
    fdo::DBusProxy,
    names::{BusName, OwnedUniqueName, WellKnownName},
    proxy::{Builder, CacheProperties},
};

const SERVICE: &str = "org.freedesktop.timedate1";
const TIMEOUT: Duration = Duration::from_secs(4);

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

trait Registry {
    async fn owner(&self) -> Result<Option<OwnedUniqueName>, ()>;
    async fn start(&self) -> Result<(), ()>;
    async fn uid(&self, name: &OwnedUniqueName) -> Result<u32, ()>;
}

impl Registry for DBusProxy<'_> {
    async fn owner(&self) -> Result<Option<OwnedUniqueName>, ()> {
        let service = BusName::try_from(SERVICE).map_err(|_| ())?;
        if !self.name_has_owner(service.clone()).await.map_err(|_| ())? {
            return Ok(None);
        }
        self.get_name_owner(service).await.map(Some).map_err(|_| ())
    }
    async fn start(&self) -> Result<(), ()> {
        let service = WellKnownName::try_from(SERVICE).map_err(|_| ())?;
        self.start_service_by_name(service, 0)
            .await
            .map(|_| ())
            .map_err(|_| ())
    }
    async fn uid(&self, name: &OwnedUniqueName) -> Result<u32, ()> {
        self.get_connection_unix_user(name.into())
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

pub(crate) async fn proxy(mode: Activation) -> Result<Proxy<'static>, ()> {
    if !local_bus(std::env::var_os("DBUS_SYSTEM_BUS_ADDRESS").as_deref()) {
        return Err(());
    }
    let conn = Connection::system().await.map_err(|_| ())?;
    let registry = DBusProxy::new(&conn).await.map_err(|_| ())?;
    let owner = destination(&registry, mode).await?;
    Builder::<Proxy<'static>>::new(&conn)
        .destination(owner)
        .interface(SERVICE)
        .path("/org/freedesktop/timedate1")
        .cache_properties(CacheProperties::No)
        .build()
        .await
        .map_err(|_| ())
}

pub(super) async fn status(mode: Activation) -> (Option<bool>, Option<bool>) {
    tokio::time::timeout(TIMEOUT, async {
        let Ok(client) = proxy(mode).await else {
            return (None, None);
        };
        tokio::join!(
            async { client.get_property::<bool>("NTP").await.ok() },
            async { client.get_property::<bool>("NTPSynchronized").await.ok() }
        )
    })
    .await
    .unwrap_or_default()
}

/// Explicit action only. This may start timedated, but never enables NTP or
/// modifies the clock. Passive startup uses status(Passive) instead.
pub async fn request_ntp_status() -> (Option<bool>, Option<bool>) {
    status(Activation::Requested).await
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
