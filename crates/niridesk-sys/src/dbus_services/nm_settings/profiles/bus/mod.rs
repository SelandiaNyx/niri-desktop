//! Passive D-Bus reads pinned to the current root-owned NM instance.
//! Never request GetSecrets. A partial list may be useful for display but
//! never authorizes activating a different connection or changing a file.

mod network;
mod physical;
mod submit;
#[cfg(test)]
mod tests;
pub(super) mod tunnel;
pub mod wifi;

use super::super::{
    access::{Server, matches_path, version_at_least},
    types_and_encode::{
        MAX_NM_SAVED_CONNECTIONS, NM_CONN_IFACE, NM_IFACE, NM_PATH, NM_SETTINGS_IFACE,
        NM_SETTINGS_PATH, NmSettingsMap,
    },
};
use super::{
    Inventory, Issue, Observation, Profile,
    model::{Identity, Network},
    physical::{AccessPoint, Binding, Direct, Wifi},
    policy::{Access, from_settings},
};
use crate::dbus_services::passive::connect_local;
use crate::net_advanced::NmSavedConnection;
use std::{collections::BTreeSet, sync::Arc, time::Duration};
use zbus::{Connection, OwnedObjectPath, Proxy};

pub(super) const READ: Duration = Duration::from_secs(6);

// Resolving the effective uid may invoke NSS. Inject a fixture identity
// only in the private bus tests and never trust USER or LOGNAME.
pub(super) struct Broker<'a>(pub(super) Server<'a>, fn() -> std::io::Result<String>);

fn failure(err: zbus::Error) -> Issue {
    // zbus 6 decodes standard org.freedesktop.DBus errors directly as
    // FDO. In particular a disappearing ActiveConnection between list
    // and property reads is a changed snapshot, not a dead system bus.
    if let zbus::Error::FDO(reason) = &err {
        use zbus::fdo::Error as Fdo;
        return match reason.as_ref() {
            Fdo::UnknownObject(_) | Fdo::NameHasNoOwner(_) => Issue::Changed,
            Fdo::AccessDenied(_) | Fdo::AuthFailed(_) => Issue::Permission,
            Fdo::NoReply(_) | Fdo::Timeout(_) | Fdo::TimedOut(_) => Issue::Timeout,
            Fdo::UnknownMethod(_)
            | Fdo::UnknownInterface(_)
            | Fdo::UnknownProperty(_)
            | Fdo::NotSupported(_) => Issue::Unsupported,
            _ => Issue::Unavailable,
        };
    }
    if let zbus::Error::MethodError(name, _, _) = &err {
        return match name.as_str().rsplit('.').next() {
            Some("PermissionDenied" | "AccessDenied" | "NotAuthorized" | "AuthFailed") => {
                Issue::Permission
            }
            Some("Cancelled" | "Canceled" | "UserCanceled" | "UserCancelled") => Issue::Cancelled,
            Some("UnknownMethod" | "UnknownProperty" | "NotSupported") => Issue::Unsupported,
            Some(
                "VersionIdMismatch" | "VersionMismatch" | "UnknownConnection" | "UnknownObject"
                | "NameHasNoOwner",
            ) => Issue::Changed,
            Some("Timeout" | "NoReply") => Issue::Timeout,
            _ => Issue::Failed,
        };
    }
    Issue::Unavailable
}

pub(super) async fn local() -> Result<Connection, Issue> {
    connect_local().await.map_err(|_| Issue::Unavailable)
}

pub(super) async fn list() -> Result<Inventory, Issue> {
    tokio::time::timeout(READ, async {
        let connection = local().await?;
        Broker::open(&connection).await?.inventory().await
    })
    .await
    .map_err(|_| Issue::Timeout)?
}

pub(super) async fn active_tunnels() -> Result<Vec<NmSavedConnection>, Issue> {
    tokio::time::timeout(READ, async {
        let connection = local().await?;
        active_on(&connection).await
    })
    .await
    .map_err(|_| Issue::Timeout)?
}

pub(super) async fn active_on(connection: &Connection) -> Result<Vec<NmSavedConnection>, Issue> {
    tokio::time::timeout(READ, async {
        Broker::open(connection).await?.active_summaries().await
    })
    .await
    .map_err(|_| Issue::Timeout)?
}

impl<'a> Broker<'a> {
    pub(super) async fn open(conn: &'a Connection) -> Result<Self, Issue> {
        Server::open(conn)
            .await
            .map(|server| Self(server, crate::fs_safe::current_username_trusted))
            .map_err(|_| Issue::Unavailable)
    }
    async fn proxy<'s>(
        &'s self,
        path: &'s str,
        interface: &'static str,
    ) -> Result<Proxy<'s>, Issue> {
        self.0
            .service
            .proxy(path, interface)
            .await
            .map_err(|_| Issue::Unavailable)
    }
    async fn verify(&self) -> Result<(), Issue> {
        self.0.service.verify().await.map_err(|_| Issue::Changed)
    }

    async fn access(&self) -> Result<Access, Issue> {
        let actor = tokio::task::spawn_blocking(self.1)
            .await
            .ok()
            .and_then(Result::ok);
        let nm = self.proxy(NM_PATH, NM_IFACE).await?;
        let version: String = nm.get_property("Version").await.map_err(failure)?;
        // A missing permission report only permits observation.
        let rights = nm.call("GetPermissions", &()).await.unwrap_or_default();
        Ok(Access {
            actor,
            rights,
            supported: version_at_least(&version, 44),
        })
    }

    async fn paths(&self) -> Result<Vec<String>, Issue> {
        let settings = self.proxy(NM_SETTINGS_PATH, NM_SETTINGS_IFACE).await?;
        let paths: Vec<OwnedObjectPath> = settings
            .call("ListConnections", &())
            .await
            .map_err(failure)?;
        if paths.len() > MAX_NM_SAVED_CONNECTIONS {
            return Err(Issue::Incomplete);
        }
        let mut found = BTreeSet::new();
        for path in paths {
            if !matches_path(path.as_str(), "Settings") || !found.insert(path.to_string()) {
                return Err(Issue::Incomplete);
            }
        }
        Ok(found.into_iter().collect())
    }

    async fn record(
        &self,
        path: &str,
        network: &Arc<Network>,
        access: &Access,
    ) -> Result<Observation, Issue> {
        if !matches_path(path, "Settings") {
            return Err(Issue::Changed);
        }
        let proxy = self.proxy(path, NM_CONN_IFACE).await?;
        let version = if access.supported {
            proxy
                .get_property::<u64>("VersionId")
                .await
                .map_err(failure)?
        } else {
            0
        };
        let unsaved: bool = proxy.get_property("Unsaved").await.map_err(failure)?;
        let flags: u32 = proxy.get_property("Flags").await.map_err(failure)?;
        let settings: NmSettingsMap = proxy.call("GetSettings", &()).await.map_err(failure)?;
        let identity = Identity {
            bus: self.0.id.clone(),
            owner: self.0.owner.clone(),
            profile: path.to_owned(),
            version,
            interface: None,
        };
        let profile = from_settings(
            identity,
            network.clone(),
            access,
            unsaved || flags != 0,
            &settings,
        )?;
        if access.supported
            && proxy
                .get_property::<u64>("VersionId")
                .await
                .map_err(failure)?
                != version
        {
            return Err(Issue::Changed);
        }
        Ok(Observation { profile, settings })
    }

    async fn inventory(&self) -> Result<Inventory, Issue> {
        let paths = self.paths().await?;
        let access = self.access().await?;
        let network = Arc::new(self.network().await?);
        let mut profiles = Vec::with_capacity(paths.len());
        let mut seen = BTreeSet::new();
        let mut incomplete = false;
        for path in &paths {
            // Bound the lifetime of even a secret-free dictionary to one
            // profile. Do not batch 256 dictionaries for a display list.
            let Ok(Observation { profile, .. }) = self.record(path, &network, &access).await else {
                incomplete = true;
                continue;
            };
            if !seen.insert(profile.summary.uuid.to_ascii_lowercase()) {
                incomplete = true
            }
            if profile.summary.conn_type != "loopback" {
                profiles.push(profile)
            }
        }
        if self.paths().await? != paths || self.network().await? != *network {
            return Err(Issue::Changed);
        }
        for row in &mut profiles {
            if incomplete {
                row.blocked = Some(Issue::Incomplete)
            }
        }
        profiles.sort_by(|a, b| {
            b.summary
                .is_active
                .cmp(&a.summary.is_active)
                .then_with(|| {
                    a.summary
                        .name
                        .to_lowercase()
                        .cmp(&b.summary.name.to_lowercase())
                })
                .then_with(|| a.summary.uuid.cmp(&b.summary.uuid))
        });
        Ok(Inventory {
            profiles,
            incomplete,
        })
    }

    /// Resolve exactly the reviewed object. Do not chase UUID, SSID or
    /// interface substitutions if an object was removed and recreated.
    pub(super) async fn selected(&self, target: &Profile) -> Result<Observation, Issue> {
        let id = &target.identity;
        if id.bus != self.0.id
            || id.owner != self.0.owner
            || !self.paths().await?.contains(&id.profile)
        {
            return Err(Issue::Changed);
        }
        let net = Arc::new(self.network().await?);
        let access = self.access().await?;
        let observed = self.record(&id.profile, &net, &access).await?;
        if self.network().await? != *net {
            return Err(Issue::Changed);
        }
        Ok(observed)
    }
}
