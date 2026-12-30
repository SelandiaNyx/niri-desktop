//! Restricted PermissionStore v2 client. Pin the running provider by bus,
//! unique name, account, PID and executable. Address every request directly
//! with NO_AUTO_START. Never enumerate tables, subscribe to signals or read
//! opaque data. PermissionStore.Changed can contain *every* application's row.

use super::{Device, Issue, Preference, session};
use std::{fs, os::unix::fs::MetadataExt, path::Path};
use zbus::{
    Connection, OwnedVariant, Proxy,
    fdo::DBusProxy,
    names::BusName,
    proxy::{Builder, CacheProperties, MethodFlags},
};

pub(super) const STORE: &str = "org.freedesktop.impl.portal.PermissionStore";
pub(super) const PATH: &str = "/org/freedesktop/impl/portal/PermissionStore";
const TABLE: &str = "devices";

#[derive(Clone, Copy)]
pub(super) enum Provider {
    Desktop,
    #[cfg(test)]
    Fixture,
}

impl Provider {
    fn executable(self, pid: u32) -> Option<(u64, u64)> {
        let path = match self {
            Self::Desktop => Path::new("/usr/lib/xdg-permission-store"),
            #[cfg(test)]
            Self::Fixture if pid == std::process::id() => Path::new("/proc/self/exe"),
            #[cfg(test)]
            Self::Fixture => return None,
        };
        let image = fs::metadata(path).ok()?;
        if !image.is_file()
            || matches!(self, Self::Desktop)
                && (image.uid() != 0 || image.mode() & 0o022 != 0 || image.mode() & 0o111 == 0)
        {
            return None;
        }
        let running = fs::metadata(format!("/proc/{pid}/exe")).ok()?;
        let stamp = (image.dev(), image.ino());
        ((running.dev(), running.ino()) == stamp).then_some(stamp)
    }
}

#[derive(Clone, Eq, PartialEq)]
pub(super) struct Authority {
    socket: session::Socket,
    bus: String,
    owner: String,
    pid: u32,
    image: (u64, u64),
}

impl Authority {
    async fn resolve(conn: &Connection, provider: Provider) -> Result<Self, Issue> {
        let socket = session::socket().await?;
        let bus = DBusProxy::new(conn).await.map_err(|_| Issue::Session)?;
        let name = BusName::try_from(STORE).map_err(|_| Issue::Protocol)?;
        // GetNameOwner is handled by the broker even when the service is
        // activatable. Never address the unowned well-known name directly.
        let owner = bus
            .get_name_owner(name.clone())
            .await
            .map_err(|err| match err {
                zbus::fdo::Error::NameHasNoOwner(_) => Issue::Stopped,
                _ => Issue::Session,
            })?;
        let unique = BusName::try_from(owner.as_str()).map_err(|_| Issue::Session)?;
        let uid = bus
            .get_connection_unix_user(unique.clone())
            .await
            .map_err(|_| Issue::Session)?;
        let pid = bus
            .get_connection_unix_process_id(unique)
            .await
            .map_err(|_| Issue::Session)?;
        if uid != socket.uid || pid == 0 {
            return Err(Issue::Session);
        }
        let image = tokio::task::spawn_blocking(move || provider.executable(pid))
            .await
            .map_err(|_| Issue::Session)?
            .ok_or(Issue::Session)?;
        if bus.get_name_owner(name).await.map_err(|_| Issue::Changed)? != owner {
            return Err(Issue::Changed);
        }
        Ok(Self {
            socket,
            bus: conn.server_guid().as_str().into(),
            owner: owner.to_string(),
            pid,
            image,
        })
    }
}

pub(super) struct Store {
    conn: Connection,
    provider: Provider,
    pub(super) authority: Authority,
}

fn failure(err: zbus::Error) -> Issue {
    use zbus::fdo::Error as Fdo;
    match err {
        zbus::Error::FDO(reason) => match *reason {
            Fdo::AccessDenied(_) | Fdo::AuthFailed(_) => Issue::Denied,
            Fdo::UnknownMethod(_)
            | Fdo::UnknownInterface(_)
            | Fdo::UnknownProperty(_)
            | Fdo::NotSupported(_) => Issue::Protocol,
            Fdo::NameHasNoOwner(_) | Fdo::UnknownObject(_) => Issue::Changed,
            _ => Issue::Unavailable,
        },
        zbus::Error::MethodError(name, _, _)
            if name.as_str() == "org.freedesktop.portal.Error.NotAllowed" =>
        {
            Issue::Denied
        }
        _ => Issue::Unavailable,
    }
}

fn decode(values: &[String]) -> Preference {
    match values {
        [] => Preference::Missing,
        [only] if only == "yes" => Preference::Allow,
        [only] if only == "no" => Preference::Deny,
        [only] if only == "ask" => Preference::Ask,
        _ => Preference::Other,
    }
}

impl Store {
    pub(super) async fn open(
        provider: Provider,
        expected: Option<&Authority>,
    ) -> Result<Self, Issue> {
        let socket = session::socket().await?;
        let conn = socket.connect().await?;
        let authority = Authority::resolve(&conn, provider).await?;
        if socket != authority.socket || expected.is_some_and(|old| old != &authority) {
            return Err(Issue::Changed);
        }
        let store = Self {
            conn,
            provider,
            authority,
        };
        let version: OwnedVariant = store
            .proxy("org.freedesktop.DBus.Properties")
            .await?
            .call_with_flags("Get", MethodFlags::NO_AUTO_START, &(STORE, "version"))
            .await
            .map_err(failure)?
            .ok_or(Issue::Protocol)?;
        if u32::try_from(version).ok() != Some(2) {
            return Err(Issue::Protocol);
        }
        Ok(store)
    }

    // The old owner can stay connected after releasing its public name.
    // Check this cheap broker fact after the final read without resolving
    // another destination, fetching data or repeating filesystem probes.
    pub(super) async fn check_owner(&self) -> Result<(), Issue> {
        let bus = DBusProxy::new(&self.conn)
            .await
            .map_err(|_| Issue::Session)?;
        let name = BusName::try_from(STORE).map_err(|_| Issue::Protocol)?;
        let current = bus.get_name_owner(name).await.map_err(|_| Issue::Changed)?;
        (current.as_str() == self.authority.owner)
            .then_some(())
            .ok_or(Issue::Changed)
    }

    pub(super) async fn check(&self) -> Result<(), Issue> {
        if Authority::resolve(&self.conn, self.provider).await? != self.authority {
            return Err(Issue::Changed);
        }
        Ok(())
    }

    async fn proxy(&self, interface: &'static str) -> Result<Proxy<'_>, Issue> {
        Builder::new(&self.conn)
            .destination(self.authority.owner.as_str())
            .interface(interface)
            .path(PATH)
            .cache_properties(CacheProperties::No)
            .build()
            .await
            .map_err(failure)
    }

    pub(super) async fn get(&self, id: &str, device: Device) -> Result<Preference, Issue> {
        let result: Result<Option<Vec<String>>, _> = self
            .proxy(STORE)
            .await?
            .call_with_flags(
                "GetPermission",
                MethodFlags::NO_AUTO_START,
                &(TABLE, device.key(), id),
            )
            .await;
        match result {
            Ok(Some(values)) => Ok(decode(&values)),
            // Missing resource and missing application both mean no editable
            // record. Do not attempt to create either of them.
            Err(zbus::Error::MethodError(name, _, _))
                if name.as_str() == "org.freedesktop.portal.Error.NotFound" =>
            {
                Ok(Preference::Missing)
            }
            Ok(None) => Err(Issue::Protocol),
            Err(err) => Err(failure(err)),
        }
    }

    pub(super) async fn set(
        &self,
        id: &str,
        device: Device,
        value: Preference,
    ) -> Result<(), Issue> {
        let setting = match value {
            Preference::Allow => "yes",
            Preference::Deny => "no",
            _ => return Err(Issue::Unsupported),
        };
        let proxy = self.proxy(STORE).await?;
        let reply: Option<()> = proxy
            .call_with_flags(
                "SetPermission",
                MethodFlags::NO_AUTO_START,
                &(TABLE, false, device.key(), id, vec![setting]),
            )
            .await
            .map_err(|err| match failure(err) {
                Issue::Denied => Issue::Denied,
                _ => Issue::Unverified,
            })?;
        reply.ok_or(Issue::Unverified)
    }
}
