//! Passive, bounded power-profiles-daemon access. Only an existing local
//! system-bus owner with the expected UID is eligible. Bind all operations
//! to that unique owner. No activation, shell command or property cache.

mod hold;
pub(super) use hold::PowerHold;
#[cfg(test)]
mod tests;

use super::super::{
    DbusServiceError,
    passive::{self, Service},
    variant_as_str, with_dbus_timeout,
};
use niridesk_ipc::{PowerProfile, PowerStatus};
use std::{collections::HashMap, time::Duration};
use zbus::{Connection, OwnedVariant, Proxy, fdo::DBusProxy, names::BusName};

const DEADLINE: Duration = Duration::from_millis(1100);
const PRIMARY: Endpoint = Endpoint {
    name: "org.freedesktop.UPower.PowerProfiles",
    path: "/org/freedesktop/UPower/PowerProfiles",
};
const LEGACY: Endpoint = Endpoint {
    name: "net.hadess.PowerProfiles",
    path: "/net/hadess/PowerProfiles",
};
const APP: &str = "org.niridesk.Shell";
const REASON: &str = "NiriDesk";
type Row = HashMap<String, OwnedVariant>;
type Result<T> = std::result::Result<T, DbusServiceError>;

fn unavailable() -> DbusServiceError {
    DbusServiceError::Rejected("power_profiles_unavailable".into())
}

fn changed() -> DbusServiceError {
    DbusServiceError::Rejected("power_profiles_changed".into())
}

fn parse(name: &str) -> Result<PowerProfile> {
    match name {
        "power-saver" => Ok(PowerProfile::Saver),
        "balanced" => Ok(PowerProfile::Balanced),
        "performance" => Ok(PowerProfile::Performance),
        _ => Err(unavailable()),
    }
}

#[cfg(test)]
pub(super) fn is_valid_ppd_profile(name: &str) -> bool {
    parse(name).is_ok()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Endpoint {
    name: &'static str,
    path: &'static str,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Observation {
    endpoint: Endpoint,
    owner: String,
    pub status: PowerStatus,
    /// Only informative when a dedicated hold connection and cookie are
    /// also live. Matching application text alone is never authority.
    ours: bool,
}

impl Observation {
    pub(super) fn same_owner(&self, other: &Self) -> bool {
        self.owner == other.owner && self.endpoint == other.endpoint
    }
}

#[derive(Clone)]
pub struct PowerProfilesClient {
    conn: Connection,
    #[cfg(test)]
    private_uid: Option<u32>,
}

impl PowerProfilesClient {
    pub async fn connect_system() -> Result<Self> {
        let conn = with_dbus_timeout(DEADLINE, "PPD connect", passive::connect_local()).await?;
        Ok(Self {
            conn,
            #[cfg(test)]
            private_uid: None,
        })
    }

    fn uid(&self) -> u32 {
        #[cfg(test)]
        if let Some(uid) = self.private_uid {
            return uid;
        }
        0
    }

    async fn endpoint(&self) -> Result<Endpoint> {
        let bus = DBusProxy::new(&self.conn).await?;
        let primary = BusName::try_from(PRIMARY.name).map_err(|_| unavailable())?;
        let legacy = BusName::try_from(LEGACY.name).map_err(|_| unavailable())?;
        let has_primary = bus.name_has_owner(primary.clone()).await?;
        let has_legacy = bus.name_has_owner(legacy.clone()).await?;
        match (has_primary, has_legacy) {
            (true, true) => {
                if bus.get_name_owner(primary).await? != bus.get_name_owner(legacy).await? {
                    return Err(changed());
                }
                Ok(PRIMARY)
            }
            (true, false) => Ok(PRIMARY),
            (false, true) => Ok(LEGACY),
            (false, false) => Err(unavailable()),
        }
    }

    async fn verified<'a>(&'a self, endpoint: Endpoint) -> Result<Service<'a>> {
        let service = Service::existing(&self.conn, endpoint.name).await?;
        let proxy = service.proxy(endpoint.path, endpoint.name).await?;
        let uid = DBusProxy::new(&self.conn)
            .await?
            .get_connection_unix_user(proxy.destination().clone())
            .await?;
        if uid != self.uid() {
            return Err(unavailable());
        }
        drop(proxy);
        service.verify().await?;
        Ok(service)
    }

    async fn sample(&self) -> Result<Observation> {
        let endpoint = self.endpoint().await?;
        let service = self.verified(endpoint).await?;
        let proxy = service.proxy(endpoint.path, endpoint.name).await?;
        let owner = proxy.destination().as_str().to_owned();
        let active = read_active(&proxy).await?;
        let profiles = names(proxy.get_property("Profiles").await?)?;
        if !profiles.contains(&active) {
            return Err(unavailable());
        }
        let holds: Vec<Row> = proxy.get_property("ActiveProfileHolds").await?;
        let degraded = proxy
            .get_property::<String>("PerformanceDegraded")
            .await
            .ok()
            .map(|value| !value.is_empty());
        let again: Vec<Row> = proxy.get_property("ActiveProfileHolds").await?;
        if holds != again
            || read_active(&proxy).await? != active
            || endpoint != self.endpoint().await?
        {
            return Err(changed());
        }
        service.verify().await?;
        Ok(Observation {
            endpoint,
            owner,
            status: PowerStatus {
                active,
                saver: profiles.contains(&PowerProfile::Saver),
                balanced: profiles.contains(&PowerProfile::Balanced),
                performance: profiles.contains(&PowerProfile::Performance),
                held_elsewhere: !holds.is_empty(),
                degraded,
            },
            ours: holds.len() == 1 && ours(&holds[0]),
        })
    }

    pub(super) async fn observation(&self) -> Result<Observation> {
        with_dbus_timeout(DEADLINE, "PPD status", self.sample()).await
    }

    pub async fn active_profile(&self) -> Result<String> {
        Ok(self.observation().await?.status.active.name().to_owned())
    }

    pub async fn available_profiles(&self) -> Result<Vec<String>> {
        let status = self.observation().await?.status;
        Ok([
            PowerProfile::Saver,
            PowerProfile::Balanced,
            PowerProfile::Performance,
        ]
        .into_iter()
        .filter(|profile| status.supports(*profile))
        .map(|profile| profile.name().to_owned())
        .collect())
    }

    pub async fn set_active_profile(&self, name: &str) -> Result<()> {
        let profile = parse(name)?;
        let before = self.observation().await?;
        self.switch(&before, profile).await.map(|_| ())
    }

    /// A manual profile change cancels outstanding application holds. Never
    /// do that implicitly, including a redundant Set of the active value.
    pub(super) async fn switch(
        &self,
        before: &Observation,
        profile: PowerProfile,
    ) -> Result<Observation> {
        with_dbus_timeout(DEADLINE, "PPD change", async {
            if before.status.held_elsewhere || !before.status.supports(profile) {
                return Err(unavailable());
            }
            if &self.sample().await? != before {
                return Err(changed());
            }
            if before.status.active == profile {
                return Ok(before.clone());
            }
            let ep = before.endpoint;
            let service = self.verified(ep).await?;
            let proxy = service.proxy(ep.path, ep.name).await?;
            if proxy.destination().as_str() != before.owner
                || read_active(&proxy).await? != before.status.active
                || !proxy
                    .get_property::<Vec<Row>>("ActiveProfileHolds")
                    .await?
                    .is_empty()
            {
                return Err(changed());
            }
            // D-Bus exposes no profile CAS. Narrow the final race by
            // checking the hold list immediately before Set. A unique
            // destination cannot activate another owner. No
            // fallback retry after an error or a lost acknowledgment.
            proxy.set_property("ActiveProfile", profile.name()).await?;
            let after = self.sample().await?;
            if !before.same_owner(&after)
                || after.status.active != profile
                || after.status.held_elsewhere
            {
                return Err(changed());
            }
            Ok(after)
        })
        .await
    }
}

async fn read_active(proxy: &Proxy<'_>) -> Result<PowerProfile> {
    parse(&proxy.get_property::<String>("ActiveProfile").await?)
}

fn names(rows: Vec<Row>) -> Result<Vec<PowerProfile>> {
    if rows.is_empty() || rows.len() > 3 {
        return Err(unavailable());
    }
    let mut names = Vec::new();
    for row in rows {
        let profile = row
            .get("Profile")
            .and_then(variant_as_str)
            .ok_or_else(unavailable)?;
        let profile = parse(&profile)?;
        if names.contains(&profile) {
            return Err(unavailable());
        }
        names.push(profile);
    }
    Ok(names)
}

fn ours(row: &Row) -> bool {
    [
        ("ApplicationId", APP),
        ("Reason", REASON),
        ("Profile", "performance"),
    ]
    .into_iter()
    .all(|(key, value)| row.get(key).and_then(variant_as_str).as_deref() == Some(value))
}
