//! Typed, non-interactive D-Bus reads for the two posture cards. Every
//! property or device read has a fixed interface, unique verified owner,
//! disabled cache and NO_AUTO_START. Only fprintd can be started explicitly.

use super::{FingerprintStatus, KeyringStatus, Provider, Query, fingerprints, keyring};
use crate::fs_safe;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use zbus::{
    Address, Connection, OwnedObjectPath, OwnedVariant, Proxy,
    address::{Transport, transport::UnixSocket},
    fdo::DBusProxy,
    names::{BusName, WellKnownName},
    proxy::{Builder, CacheProperties, MethodFlags},
};

const READER: &str = "net.reactivated.Fprint";
const KEYRING: &str = "org.freedesktop.secrets";
const CALL: MethodFlags = MethodFlags::NO_AUTO_START;

struct Bus<'a> {
    connection: &'a Connection,
    registry: DBusProxy<'a>,
    service: &'static str,
    expected_uid: u32,
}

fn current_user() -> Result<u32, ()> {
    let uid = fs_safe::effective_uid();
    (uid != 0 && fs_safe::real_uid() == uid)
        .then_some(uid)
        .ok_or(())
}

fn local_session(uid: u32) -> Result<Address, ()> {
    let address = Address::session().map_err(|_| ())?;
    let Transport::Unix(unix) = address.transport() else {
        return Err(());
    };
    let UnixSocket::File(path) = unix.path() else {
        return Err(());
    };
    if !path.is_absolute()
        || path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(());
    }
    let socket = std::fs::symlink_metadata(path).map_err(|_| ())?;
    if socket.uid() != uid || !socket.file_type().is_socket() {
        return Err(());
    }
    Ok(address)
}

pub(super) async fn keyring_status(query: Query) -> Result<KeyringStatus, ()> {
    let uid = current_user()?;
    let address = tokio::task::spawn_blocking(move || local_session(uid))
        .await
        .map_err(|_| ())??;
    let connection = zbus::connection::Builder::address(address)
        .build()
        .await
        .map_err(|_| ())?;
    let registry = DBusProxy::new(&connection).await.map_err(|_| ())?;
    let source = Bus {
        connection: &connection,
        registry,
        service: KEYRING,
        expected_uid: uid,
    };
    keyring(&source, query).await
}

pub(super) async fn fingerprint_status(query: Query) -> Result<FingerprintStatus, ()> {
    current_user()?;
    if let Some(address) = std::env::var_os("DBUS_SYSTEM_BUS_ADDRESS")
        && !matches!(
            address.to_str(),
            Some(
                "unix:path=/run/dbus/system_bus_socket"
                    | "unix:path=/var/run/dbus/system_bus_socket"
            )
        )
    {
        return Err(());
    }
    let connection = Connection::system().await.map_err(|_| ())?;
    let registry = DBusProxy::new(&connection).await.map_err(|_| ())?;
    let source = Bus {
        connection: &connection,
        registry,
        service: READER,
        expected_uid: 0,
    };
    fingerprints(&source, query).await
}

impl Bus<'_> {
    async fn proxy<'a>(
        &'a self,
        owner: &'a str,
        path: &'a str,
        interface: &'static str,
    ) -> Result<Proxy<'a>, ()> {
        let unique = BusName::try_from(owner).map_err(|_| ())?;
        if !matches!(unique, BusName::Unique(_)) || path.len() > 1024 {
            return Err(());
        }
        Builder::<Proxy<'a>>::new(self.connection)
            .destination(unique)
            .path(path)
            .interface(interface)
            .cache_properties(CacheProperties::No)
            .build()
            .await
            .map_err(|_| ())
    }
}

impl Provider for Bus<'_> {
    async fn owner(&self) -> Result<Option<String>, ()> {
        let name = BusName::try_from(self.service).map_err(|_| ())?;
        if !self
            .registry
            .name_has_owner(name.clone())
            .await
            .map_err(|_| ())?
        {
            return Ok(None);
        }
        let owner = self.registry.get_name_owner(name).await.map_err(|_| ())?;
        let unique = BusName::try_from(owner.as_str()).map_err(|_| ())?;
        let uid = self
            .registry
            .get_connection_unix_user(unique)
            .await
            .map_err(|_| ())?;
        if uid != self.expected_uid {
            return Err(());
        }
        Ok(Some(owner.to_string()))
    }

    async fn start_reader(&self) -> Result<(), ()> {
        if self.service != READER || self.expected_uid != 0 {
            return Err(());
        }
        let name = WellKnownName::try_from(READER).map_err(|_| ())?;
        self.registry
            .start_service_by_name(name, 0)
            .await
            .map(|_| ())
            .map_err(|_| ())
    }

    async fn enrollment(&self, owner: &str) -> Result<FingerprintStatus, ()> {
        let manager = self
            .proxy(
                owner,
                "/net/reactivated/Fprint/Manager",
                "net.reactivated.Fprint.Manager",
            )
            .await?;
        let reply: zbus::Result<Option<OwnedObjectPath>> =
            manager.call_with_flags("GetDefaultDevice", CALL, &()).await;
        let path = match reply {
            Ok(Some(path)) if path.as_str().starts_with("/net/reactivated/Fprint/") => path,
            Err(zbus::Error::MethodError(name, _, _))
                if name.as_str() == "net.reactivated.Fprint.Error.NoSuchDevice" =>
            {
                return Ok(FingerprintStatus::NoReader);
            }
            _ => return Err(()),
        };
        let device = self
            .proxy(owner, path.as_str(), "net.reactivated.Fprint.Device")
            .await?;
        // The empty username selects the D-Bus caller. A supplied USER
        // variable could otherwise query a different account through Polkit.
        let reply: zbus::Result<Option<Vec<String>>> = device
            .call_with_flags("ListEnrolledFingers", CALL, &("",))
            .await;
        match reply {
            Ok(Some(names)) if names.len() <= 32 => Ok(FingerprintStatus::Count(names.len())),
            Err(zbus::Error::MethodError(name, _, _))
                if name.as_str() == "net.reactivated.Fprint.Error.NoEnrolledPrints" =>
            {
                Ok(FingerprintStatus::Count(0))
            }
            _ => Err(()),
        }
    }

    async fn collection(&self, owner: &str) -> Result<KeyringStatus, ()> {
        let service = self
            .proxy(
                owner,
                "/org/freedesktop/secrets",
                "org.freedesktop.Secret.Service",
            )
            .await?;
        let path: OwnedObjectPath = service
            .call_with_flags("ReadAlias", CALL, &("default",))
            .await
            .map_err(|_| ())?
            .ok_or(())?;
        if path.as_str() == "/" {
            return Ok(KeyringStatus::NoDefaultCollection);
        }
        let properties = self
            .proxy(owner, path.as_str(), "org.freedesktop.DBus.Properties")
            .await?;
        let value: OwnedVariant = properties
            .call_with_flags(
                "Get",
                CALL,
                &("org.freedesktop.Secret.Collection", "Locked"),
            )
            .await
            .map_err(|_| ())?
            .ok_or(())?;
        Ok(if bool::try_from(value).map_err(|_| ())? {
            KeyringStatus::Locked
        } else {
            KeyringStatus::Unlocked
        })
    }
}
