//! Resolve a clicked AP before asking for credentials. Saved networks
//! must use their own revision-bound operation. An unreadable or colliding
//! profile never authorizes creating a duplicate or replacing a password.

use super::super::super::{
    Action,
    transaction::{self, Manager},
};
use super::super::{Access, Binding, Direct};
use super::session::Session;
use super::*;

pub enum Review {
    Saved(Box<Change>),
    Fresh(Box<Join>),
    Leave(Box<Leave>),
}

pub struct Join {
    pub(super) target: Hotspot,
    pub(super) actor: String,
    pub(super) network: Arc<Network>,
    pub(super) paths: Vec<String>,
    versions: Vec<(String, u64)>,
}

impl Join {
    pub fn hotspot(&self) -> &Hotspot {
        &self.target
    }
    /// Close the interval between listing the first profile and sending
    /// a passphrase. A second type/SSID edit can occur without changing
    /// ListConnections. Do not disclose the password on stale authority.
    pub(super) async fn validate_dispatch(
        &self,
        next: &Self,
        broker: &Broker<'_>,
        gate: &impl Gate,
    ) -> Result<(), Issue> {
        if next.actor != self.actor
            || next.network != self.network
            || next.paths != self.paths
            || next.versions != self.versions
        {
            return Err(Issue::Changed);
        }
        for (path, version) in &self.versions {
            let proxy = broker.proxy(path, super::super::NM_CONN_IFACE).await?;
            if proxy
                .get_property::<u64>("VersionId")
                .await
                .map_err(failure)?
                != *version
            {
                return Err(Issue::Changed);
            }
        }
        if broker.paths().await? != self.paths || *self.network != broker.network().await? {
            return Err(Issue::Changed);
        }
        let access = broker.access().await?;
        require_control(&access)?;
        if !permitted(
            &access,
            "org.freedesktop.NetworkManager.settings.modify.own",
        ) {
            return Err(Issue::Permission);
        }
        if gate.local().await? != self.actor {
            return Err(Issue::Changed);
        }
        broker.hotspot(&self.target).await
    }

    pub fn requires_passphrase(&self) -> bool {
        matches!(
            self.target.view.security,
            WifiSecurity::Wpa2 | WifiSecurity::Wpa3
        )
    }
}

pub struct Leave(pub(super) Session);
impl Leave {
    pub fn hotspot(&self) -> &Hotspot {
        &self.0.target
    }
}

fn permitted(rights: &Access, key: &str) -> bool {
    rights.rights.get(key).is_some_and(|v| v == "yes")
}

pub(super) fn require_control(rights: &Access) -> Result<(), Issue> {
    if !rights.supported {
        return Err(Issue::Unsupported);
    }
    if !permitted(rights, "org.freedesktop.NetworkManager.network-control") {
        return Err(Issue::Permission);
    }
    Ok(())
}

pub(super) fn same_ssid(map: &NmSettingsMap, ssid: &str) -> Result<bool, Issue> {
    let value = map
        .get(WIFI)
        .and_then(|m| m.get("ssid"))
        .ok_or(Issue::Incomplete)?;
    let bytes = Vec::<u8>::try_from(value.try_clone().map_err(|_| Issue::Incomplete)?)
        .map_err(|_| Issue::Incomplete)?;
    Ok(bytes == ssid.as_bytes())
}

// The same selected-profile review is used by both Studio cards. Inject
// only local session evidence in private wire tests, never the owner check.
struct Selected<'a, 'b, G>(&'a Broker<'b>, &'a G);

impl<G: Gate> Manager for Selected<'_, '_, G> {
    async fn guard(&self) -> Result<(), Issue> {
        self.1.local().await.map(|_| ())
    }
    async fn observe(&self, p: &Profile) -> Result<Observation, Issue> {
        self.0.selected(p).await
    }
    async fn link(&self, state: &Observation, route: &Direct) -> Result<Binding, Issue> {
        self.0.binding(&state.profile, route, &state.settings).await
    }
    async fn write(&self, _: &Change, _: &NmSettingsMap) -> Result<Option<String>, Issue> {
        // No command can be sent through this review-only adapter.
        Err(Issue::Unsupported)
    }
}

impl Hotspot {
    pub async fn review(&self) -> Result<Review, Issue> {
        timeout(READ, async {
            let conn = local().await?;
            self.prepare(&Broker::open(&conn).await?, &Local).await
        })
        .await
        .map_err(|_| Issue::Timeout)?
    }

    pub(super) async fn prepare(
        &self,
        broker: &Broker<'_>,
        gate: &impl Gate,
    ) -> Result<Review, Issue> {
        broker.hotspot(self).await?;
        let access = broker.access().await?;
        require_control(&access)?;
        let network = Arc::new(broker.network().await?);
        network.direct_topology()?;
        let paths = broker.paths().await?;
        let mut saved = None;
        let mut versions = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for object in &paths {
            let row = broker.record(object, &network, &access).await?;
            if !seen.insert(row.profile.summary.uuid.to_ascii_lowercase()) {
                return Err(Issue::Incomplete);
            }
            if row.profile.summary.conn_type != WIFI {
                continue;
            }
            versions.push((object.clone(), row.profile.identity.version));
            if self.view.active
                && !network
                    .active
                    .iter()
                    .any(|a| a.path == self.adapter.active && &a.profile == object)
            {
                continue;
            }
            if !same_ssid(&row.settings, &self.ap.ssid)? {
                continue;
            }
            // A profile left free to roam cannot promise this specific
            // AP. Leave the profile intact and route that choice through
            // the saved-networks card, even if one AP is visible now.
            if !self.view.active && !wire::pins_ap(&row.settings, self) {
                return Err(Issue::SavedChoice);
            }
            if saved.replace(row.profile).is_some() {
                return Err(Issue::SavedChoice);
            }
        }
        if broker.paths().await? != paths || *network != broker.network().await? {
            return Err(Issue::Changed);
        }
        let actor = gate.local().await?;
        let result = if let Some(profile) = saved {
            if self.view.active && profile.blocked == Some(Issue::Unsaved) {
                let session = Session::verify(
                    broker,
                    self,
                    &actor,
                    &profile.identity.profile,
                    &self.adapter.active,
                )
                .await?;
                Review::Leave(Box::new(Leave(session)))
            } else {
                let action = if self.view.active {
                    Action::Disconnect
                } else {
                    Action::Connect
                };
                let plan = transaction::review(&Selected(broker, gate), &profile, action).await?;
                let binding = plan.binding.as_ref().ok_or(Issue::DeviceSelection)?;
                if binding.device != self.adapter.path
                    || binding.udi != self.adapter.udi
                    || binding.wifi.as_slice() != std::slice::from_ref(&self.ap)
                {
                    return Err(Issue::SavedChoice);
                }
                Review::Saved(Box::new(plan))
            }
        } else {
            if self.view.active || self.adapter.active != "/" {
                return Err(Issue::Changed);
            }
            if !permitted(
                &access,
                "org.freedesktop.NetworkManager.settings.modify.own",
            ) {
                return Err(Issue::Permission);
            }
            Review::Fresh(Box::new(Join {
                target: self.clone(),
                actor,
                network,
                paths,
                versions,
            }))
        };
        broker.hotspot(self).await?;
        Ok(result)
    }
}
