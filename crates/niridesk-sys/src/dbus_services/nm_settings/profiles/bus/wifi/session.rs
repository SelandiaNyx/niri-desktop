//! Temporary activation and its one safe inverse. A reply path is not
//! proof of activation. Verify owner, ACL, storage policy, AP, selected
//! device and applied revision before constructing a receipt. Never delete
//! a profile directly and never retry a write after an ambiguous result.

use super::super::super::{physical, policy};
use super::super::{Binding, NM_CONN_IFACE};
use super::review::{require_control, same_ssid};
use super::*;

pub(super) const VOLATILE_UNSAVED: u32 = 0x04 | 0x01;

/// The keyfile plugin can expose an in-memory profile via a private runtime
/// file. Inspect only the reported name, never open or delete anything here.
/// A persistent directory, a nested path or a changed location cannot grant
/// disconnect rights even if other properties claim a volatile connection.
pub(super) fn temporary_location(value: &str) -> bool {
    value.is_empty()
        || value
            .strip_prefix("/run/NetworkManager/system-connections/")
            .and_then(|name| name.strip_suffix(".nmconnection"))
            .is_some_and(|stem| {
                !stem.is_empty()
                    && stem.len() <= 255 - ".nmconnection".len()
                    && !stem.contains('/')
                    && !stem.chars().any(char::is_control)
                    && !matches!(stem, "." | "..")
            })
}

#[derive(Clone)]
pub(super) struct Session {
    pub(super) target: Hotspot,
    actor: String,
    profile: Profile,
    binding: Binding,
    location: String,
}

// During NM transitions the two reads of Active.State or membership
// may straddle an update. Only discard an unstable read on the same
// verified owner. No call that changes the network is ever retried.
async fn network_sample(broker: &Broker<'_>) -> Result<Network, Issue> {
    match broker.network().await {
        Err(Issue::Changed) => {
            broker.verify().await?;
            Err(Issue::Transition)
        }
        other => other,
    }
}

impl Session {
    fn same(&self, other: &Self) -> bool {
        self.actor == other.actor
            && self.profile == other.profile
            && self.binding == other.binding
            && self.location == other.location
            && self.target.same(&other.target)
    }

    pub(super) async fn verify(
        broker: &Broker<'_>,
        target: &Hotspot,
        user: &str,
        profile: &str,
        active: &str,
    ) -> Result<Self, Issue> {
        Self::sample(broker, target, user, profile, active, &mut None).await
    }

    async fn sample(
        broker: &Broker<'_>,
        target: &Hotspot,
        user: &str,
        profile: &str,
        active: &str,
        revision: &mut Option<u64>,
    ) -> Result<Self, Issue> {
        let access = broker.access().await?;
        require_control(&access)?;
        let net = Arc::new(network_sample(broker).await?);
        let Some(live) = net.active.iter().find(|a| a.path == active) else {
            return Err(Issue::Transition);
        };
        if live.profile != profile
            || live.devices.as_slice() != std::slice::from_ref(&target.adapter.path)
            || live.kind != WIFI
            || live.specific != "/" && live.specific != target.ap.path
        {
            return Err(Issue::Changed);
        }
        match live.state {
            1 => return Err(Issue::Transition),
            2 => {}
            _ => return Err(Issue::Changed),
        }
        let radio = broker.radio().await?;
        let adapter = radio
            .adapters
            .iter()
            .find(|d| d.path == target.adapter.path)
            .cloned()
            .ok_or(Issue::Changed)?;
        if adapter.udi != target.adapter.udi || adapter.interface != target.adapter.interface {
            return Err(Issue::Changed);
        }
        if adapter.active != "/" && adapter.active != active
            || adapter.current != "/" && adapter.current != target.ap.path
        {
            return Err(Issue::Changed);
        }
        if adapter.state != 100 || adapter.active != active || adapter.current != target.ap.path {
            return Err(Issue::Transition);
        }
        // An activating device can still be obtaining a lease. Inspect
        // the complete topology only after both objects report readiness.
        net.direct_topology()?;
        let row = broker
            .row(Arc::new(radio), &adapter, &target.ap.path)
            .await?
            .ok_or(Issue::Changed)?;
        if row.ap != target.ap || !row.view.active {
            return Err(Issue::Changed);
        }
        let current = broker.record(profile, &net, &access).await?;
        let p = broker.proxy(profile, NM_CONN_IFACE).await?;
        let saved = &current.profile;
        let location: String = p.get_property("Filename").await.map_err(failure)?;
        if *revision.get_or_insert(saved.identity.version) != saved.identity.version {
            return Err(Issue::Changed);
        }
        if saved.blocked != Some(Issue::Unsaved)
            || saved.summary.name != target.ap.ssid
            || saved.shared
            || !saved.summary.is_active
            || saved.summary.autoconnect
            || !same_ssid(&current.settings, &row.ap.ssid)?
            || !wire::own_public(&current.settings, &row, user)
            || !policy::safe_keys(&current.settings)
            || !physical::simple(&current.settings, WIFI)
            || p.get_property::<u32>("Flags").await.map_err(failure)? != VOLATILE_UNSAVED
            || !p.get_property::<bool>("Unsaved").await.map_err(failure)?
            || !temporary_location(&location)
        {
            return Err(Issue::Protected);
        }
        let Route::Direct(link) = saved.direct(Some(live))? else {
            return Err(Issue::Protected);
        };
        let binding = broker.binding(saved, &link, &current.settings).await?;
        if binding.wifi.as_slice() != std::slice::from_ref(&row.ap)
            || !binding.matches(&link)
            || p.get_property::<String>("Filename")
                .await
                .map_err(failure)?
                != location
            || p.get_property::<u64>("VersionId").await.map_err(failure)? != saved.identity.version
        {
            return Err(Issue::Changed);
        }
        if *net != network_sample(broker).await? {
            return Err(Issue::Transition);
        }
        broker.verify().await?;
        Ok(Self {
            target: row,
            profile: current.profile,
            actor: user.into(),
            location,
            binding,
        })
    }
}

fn same_peers(before: &Network, after: &Network, device: &str, activation: &str) -> bool {
    let keep = |d: &&super::super::super::model::Device| d.path != device;
    before.enabled == after.enabled
        && before
            .devices
            .iter()
            .filter(keep)
            .eq(after.devices.iter().filter(keep))
        && before
            .active
            .iter()
            .filter(|a| a.path != activation)
            .all(|a| {
                after
                    .active
                    .iter()
                    .any(|b| b.path == a.path && a.stable_match(b))
            })
        && before
            .active
            .iter()
            .filter(|a| a.path != activation)
            .count()
            == after.active.iter().filter(|a| a.path != activation).count()
        && (before.primary == after.primary
            || before.primary == activation
            || after.primary == activation)
}

#[derive(Clone)]
pub struct Temporary(Session);

impl Temporary {
    pub fn hotspot(&self) -> &Hotspot {
        &self.0.target
    }
    /// The same interface label and BSSID can belong to a replacement
    /// connection. Suppress stale undo even before the full live check.
    pub fn can_undo(&self, current: &Hotspot) -> bool {
        current.summary().active && current.restriction().is_none() && self.0.target.same(current)
    }

    pub async fn review_undo(&self) -> Result<Leave, Issue> {
        let Review::Leave(leave) = self.0.target.review().await? else {
            return Err(Issue::Changed);
        };
        if !self.0.same(&leave.0) {
            return Err(Issue::Changed);
        }
        Ok(*leave)
    }
}

fn dispatched(issue: Issue) -> Issue {
    match issue {
        Issue::Cancelled | Issue::Permission | Issue::Unsupported => issue,
        _ => Issue::Unverified,
    }
}

impl Join {
    pub async fn apply(self, pass: Option<Passphrase>) -> Result<Temporary, Issue> {
        let _guard = WRITER.try_lock().map_err(|_| Issue::Busy)?;
        timeout(Duration::from_secs(68), async {
            let conn = local().await?;
            self.execute(&Broker::open(&conn).await?, &Local, pass)
                .await
        })
        .await
        .map_err(|_| Issue::Unverified)?
    }

    pub(super) async fn execute(
        self,
        broker: &Broker<'_>,
        gate: &impl Gate,
        pass: Option<Passphrase>,
    ) -> Result<Temporary, Issue> {
        if !wire::acceptable(self.target.view.security, pass.as_ref()) {
            return Err(Issue::BadPassphrase);
        }
        let Review::Fresh(new) = self.target.prepare(broker, gate).await? else {
            return Err(Issue::Changed);
        };
        let mut agent = if pass.is_some() {
            Some(
                timeout(READ, agent::Agent::start(broker))
                    .await
                    .map_err(|_| Issue::Timeout)??,
            )
        } else {
            None
        };
        let outcome = self
            .activate(broker, gate, &new, pass, agent.as_mut())
            .await;
        if let Some(agent) = agent {
            agent.stop(broker).await;
        }
        let (profile, activation) = outcome?;
        self.verify_activation(broker, profile, activation).await
    }

    async fn activate(
        &self,
        broker: &Broker<'_>,
        gate: &impl Gate,
        new: &Join,
        pass: Option<Passphrase>,
        agent: Option<&mut agent::Agent>,
    ) -> Result<(String, String), Issue> {
        self.validate_dispatch(new, broker, gate).await?;
        let reply = timeout(
            Duration::from_secs(16),
            wire::add(broker, &self.target, &self.actor),
        )
        .await;
        let (profile, activation) = reply.map_err(|_| Issue::Unverified)?.map_err(dispatched)?;
        if self.paths.contains(&profile) || self.network.active.iter().any(|a| a.path == activation)
        {
            return Err(Issue::Unverified);
        }
        if let Some(pass) = pass {
            let agent = agent.ok_or(Issue::Unverified)?;
            timeout(
                Duration::from_secs(9),
                agent.answer(broker, self, &profile, pass),
            )
            .await
            .map_err(|_| Issue::Unverified)?
            .map_err(dispatched)?;
        }
        Ok((profile, activation))
    }

    async fn verify_activation(
        &self,
        broker: &Broker<'_>,
        profile: String,
        activation: String,
    ) -> Result<Temporary, Issue> {
        let mut revision = None;
        for _ in 0..90 {
            match Session::sample(
                broker,
                &self.target,
                &self.actor,
                &profile,
                &activation,
                &mut revision,
            )
            .await
            {
                Ok(session) => {
                    if !same_peers(
                        &self.network,
                        &session.profile.network,
                        &self.target.adapter.path,
                        &activation,
                    ) {
                        return Err(Issue::Unverified);
                    }
                    return Ok(Temporary(session));
                }
                Err(Issue::Transition) => tokio::time::sleep(Duration::from_millis(350)).await,
                Err(_) => return Err(Issue::Unverified),
            }
        }
        Err(Issue::Unverified)
    }
}

impl Leave {
    pub async fn apply(self) -> Result<(), Issue> {
        let _guard = WRITER.try_lock().map_err(|_| Issue::Busy)?;
        timeout(Duration::from_secs(24), async {
            let conn = local().await?;
            self.execute(&Broker::open(&conn).await?, &Local).await
        })
        .await
        .map_err(|_| Issue::Unverified)?
    }

    pub(super) async fn execute(self, broker: &Broker<'_>, gate: &impl Gate) -> Result<(), Issue> {
        let target = &self.0.target;
        let active = &target.adapter.active;
        let profile = &self.0.profile.identity.profile;
        let actor = gate.local().await?;
        let latest = Session::verify(broker, target, &actor, profile, active).await?;
        if !self.0.same(&latest) || gate.local().await? != self.0.actor {
            return Err(Issue::Changed);
        }
        // Recheck the locally active user and service after the full
        // applied-settings read. Never fall back to device Disconnect.
        require_control(&broker.access().await?)?;
        broker.verify().await?;
        let nm = broker.proxy(NM_PATH, NM_IFACE).await?;
        let object = zbus::ObjectPath::try_from(active.as_str()).map_err(|_| Issue::Changed)?;
        nm.call_with_flags::<_, _, ()>(
            "DeactivateConnection",
            MethodFlags::NO_AUTO_START,
            &(object,),
        )
        .await
        .map_err(failure)
        .map_err(dispatched)?
        .ok_or(Issue::Unverified)?;
        for _ in 0..35 {
            let network = match network_sample(broker).await {
                Ok(net) => net,
                Err(Issue::Transition) => {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    continue;
                }
                Err(_) => return Err(Issue::Unverified),
            };
            if !same_peers(
                &self.0.profile.network,
                &network,
                &target.adapter.path,
                active,
            ) {
                return Err(Issue::Unverified);
            }
            if network
                .active
                .iter()
                .all(|a| a.path != *active && a.profile != *profile)
                && !broker
                    .paths()
                    .await
                    .map_err(|_| Issue::Unverified)?
                    .contains(profile)
            {
                let radio = broker.radio().await.map_err(|_| Issue::Unverified)?;
                if radio.adapters.iter().any(|d| {
                    d.path == target.adapter.path
                        && d.udi == target.adapter.udi
                        && d.interface == target.adapter.interface
                        && d.state == 30
                        && d.active == "/"
                        && d.current == "/"
                }) {
                    return Ok(());
                }
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        Err(Issue::Unverified)
    }
}

#[cfg(test)]
#[test]
fn only_unnamed_or_flat_runtime_keyfiles_can_be_temporary() {
    assert!(temporary_location(""));
    let root = "/run/NetworkManager/system-connections";
    assert!(temporary_location(&format!(
        "{root}/Studio 设备.nmconnection"
    )));
    for value in [
        "/etc/NetworkManager/system-connections/a.nmconnection",
        "/run/other/a.nmconnection",
        "/run/NetworkManager/system-connections.txt",
    ] {
        assert!(!temporary_location(value));
    }
    for name in [
        ".nmconnection",
        "dir/a.nmconnection",
        "../a.nmconnection",
        "a\n.nmconnection",
        "a.ini",
        "/a.nmconnection",
    ] {
        assert!(!temporary_location(&format!("{root}/{name}")));
    }
}
