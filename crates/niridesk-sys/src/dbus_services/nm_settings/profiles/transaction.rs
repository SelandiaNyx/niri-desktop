//! Review and commit take separate observations. A request returning
//! successfully is not activation. Follow its exact object to the final
//! state and offer an inverse only after observing the requested change.
//! In particular a user cancelling authentication cannot become success
//! just because a different tool edited the profile meanwhile.

use super::super::{access::WRITER, types_and_encode::NM_MUTATE_TIMEOUT};
use super::{
    Action, Binding, Change, Issue, NmSettingsMap, Observation, Profile, Receipt, Route,
    TunnelProof,
    bus::{self, Broker, READ},
    physical::Direct,
    policy,
};
use std::{sync::Arc, time::Duration};
use tokio::time::timeout;

pub(super) trait Manager {
    async fn guard(&self) -> Result<(), Issue>;
    async fn observe(&self, target: &Profile) -> Result<Observation, Issue>;
    async fn link(&self, state: &Observation, route: &Direct) -> Result<Binding, Issue> {
        let _ = (state, route);
        Err(Issue::Unsupported)
    }
    async fn tunnel(&self, state: &Observation, route: &Route) -> Result<TunnelProof, Issue> {
        let _ = (state, route);
        Err(Issue::Unsupported)
    }
    async fn write(&self, change: &Change, map: &NmSettingsMap) -> Result<Option<String>, Issue>;
}

impl Manager for Broker<'_> {
    async fn guard(&self) -> Result<(), Issue> {
        crate::net_control::can_edit_dns_locally()
            .await
            .map_err(Into::into)
    }
    async fn observe(&self, target: &Profile) -> Result<Observation, Issue> {
        self.selected(target).await
    }
    async fn link(&self, state: &Observation, route: &Direct) -> Result<Binding, Issue> {
        self.binding(&state.profile, route, &state.settings).await
    }
    async fn tunnel(&self, state: &Observation, route: &Route) -> Result<TunnelProof, Issue> {
        self.tunnel_proof(&state.profile, route, &state.settings)
            .await
    }
    async fn write(&self, change: &Change, map: &NmSettingsMap) -> Result<Option<String>, Issue> {
        self.submit(change, map, self.guard()).await
    }
}

pub(super) async fn prepare(before: &Profile, action: Action) -> Result<Change, Issue> {
    before.route(action)?;
    timeout(READ, async {
        let conn = bus::local().await?;
        review(&Broker::open(&conn).await?, before, action).await
    })
    .await
    .map_err(|_| Issue::Timeout)?
}

pub(super) async fn apply(change: Change) -> Result<Receipt, Issue> {
    let _lock = WRITER.try_lock().map_err(|_| Issue::Busy)?;
    let conn = timeout(READ, bus::local())
        .await
        .map_err(|_| Issue::Timeout)??;
    let broker = timeout(READ, Broker::open(&conn))
        .await
        .map_err(|_| Issue::Timeout)??;
    execute(&broker, change).await
}

#[derive(Default)]
struct Evidence {
    binding: Option<Binding>,
    tunnel: Option<Arc<TunnelProof>>,
}

impl Evidence {
    fn inverse_of(&self, change: &Change) -> bool {
        match (&self.binding, &self.tunnel, &change.binding, &change.tunnel) {
            (Some(now), None, Some(old), None) => now.inverse_of(old),
            (None, Some(now), None, Some(old)) => now.inverse_of(old),
            (None, None, None, None) => matches!(change.action, Action::Automatic(_)),
            _ => false,
        }
    }
}

async fn capture(
    manager: &impl Manager,
    state: &Observation,
    route: &Route,
) -> Result<Evidence, Issue> {
    let mut result = Evidence::default();
    match route {
        Route::Automatic => {}
        Route::Direct(link) => {
            let binding = manager.link(state, link).await?;
            if !binding.matches(link) {
                return Err(Issue::Changed);
            }
            result.binding = Some(binding);
        }
        Route::Tunnel { .. } => {
            // Keep direct-link receipts small. Clones of an undo row only
            // need to share this immutable evidence.
            result.tunnel = Some(Arc::new(manager.tunnel(state, route).await?));
        }
    }
    Ok(result)
}

async fn check(
    manager: &impl Manager,
    before: &Profile,
    action: Action,
) -> Result<(Observation, Evidence), Issue> {
    before.route(action)?;
    let current = manager.observe(before).await?;
    let route = current.profile.route(action)?;
    if current.profile != *before {
        return Err(Issue::Changed);
    }
    let evidence = capture(manager, &current, &route).await?;
    // The remote guard is run after discovery, including at commit and
    // undo. A failed local/seat/SSH check never grants a write.
    manager.guard().await?;
    Ok((current, evidence))
}

pub(super) async fn review(
    manager: &impl Manager,
    before: &Profile,
    action: Action,
) -> Result<Change, Issue> {
    let (state, Evidence { binding, tunnel }) = check(manager, before, action).await?;
    Ok(Change {
        roaming_accepted: false,
        binding,
        tunnel,
        before: state.profile,
        action,
        route: before.route(action)?,
    })
}

pub(super) async fn execute(manager: &impl Manager, change: Change) -> Result<Receipt, Issue> {
    if change.roaming_network().is_some() && !change.roaming_accepted {
        return Err(Issue::AccessPoint);
    }
    let (mut observed, Evidence { binding, tunnel }) =
        timeout(READ, check(manager, &change.before, change.action))
            .await
            .map_err(|_| Issue::Timeout)??;
    if change.binding != binding
        || change.tunnel != tunnel
        || change.route != observed.profile.route(change.action)?
    {
        return Err(Issue::Changed);
    }
    if let Action::Automatic(want) = change.action {
        policy::patch(&mut observed.settings, want)?;
    }
    let budget = match change.action {
        Action::Automatic(_) => Duration::from_secs(50),
        _ => NM_MUTATE_TIMEOUT,
    };
    let reply = timeout(budget, manager.write(&change, &observed.settings))
        .await
        .unwrap_or(Err(Issue::Timeout));
    // A lost reply, late authorization or timeout may leave an operation
    // pending. Never replay it or tear down a connection speculatively.
    timeout(
        Duration::from_secs(45),
        finish(manager, &change, &observed, reply),
    )
    .await
    .unwrap_or(Err(Issue::Unverified))
}

/// NetworkManager can update the saved revision while a WireGuard
/// or personal Wi-Fi activation obtains secrets. Public settings never prove why it changed.
/// Accept one increment only after a successful activation, with the exact
/// returned object, stable peers, and full saved/applied public agreement.
/// All pre-dispatch checks and inverse reviews still compare exact versions.
fn activation_revision(change: &Change, now: &Profile, saved: &NmSettingsMap) -> bool {
    let eligible = match change.before.summary.conn_type.as_str() {
        "wireguard" => change.tunnel.is_some(),
        "802-11-wireless" => {
            change.binding.is_some()
                && matches!(
                    saved
                        .get("802-11-wireless-security")
                        .and_then(|m| m.get("key-mgmt"))
                        .and_then(|v| <&str>::try_from(v).ok()),
                    Some("wpa-psk" | "sae")
                )
        }
        _ => false,
    };
    change.action == Action::Connect
        && eligible
        && change.before.identity.version.checked_add(1) == Some(now.identity.version)
}

fn verified(change: &Change, old: &Observation, current: &Observation, path: Option<&str>) -> bool {
    let prior = &change.before;
    let now = &current.profile;
    if !prior.identity.same_target(&now.identity)
        || prior.summary.name != now.summary.name
        || prior.summary.uuid != now.summary.uuid
        || prior.summary.conn_type != now.summary.conn_type
        || now.blocked.is_some()
        || prior.shared != now.shared
    {
        return false;
    }
    match change.action {
        Action::Automatic(want) => {
            path.is_none()
                && now.identity.version > prior.identity.version
                && now.summary.autoconnect == want
                && now.network == prior.network
                && now.summary.is_active == prior.summary.is_active
                && policy::unchanged_except_auto(&old.settings, &current.settings)
        }
        Action::Connect | Action::Disconnect => {
            if (now.identity.version != prior.identity.version
                && !activation_revision(change, now, &old.settings))
                || prior.summary.autoconnect != now.summary.autoconnect
                || !prior.network.same_outside(&now.network, prior)
                || !policy::same_runtime_profile(&old.settings, &current.settings)
            {
                return false;
            }
            let Ok(active) = now
                .network
                .activity(&now.identity.profile, &now.summary.uuid)
            else {
                return false;
            };
            match change.action {
                Action::Connect => {
                    active.is_some_and(|a| Some(a.path.as_str()) == path && a.state == 2)
                        && now.summary.is_active
                        && now.route(Action::Disconnect).is_ok()
                }
                // A disappearing active object alone is inconclusive. A
                // same-name replacement, unmanaged device or still-active
                // software interface cannot safely be reconnected by undo.
                Action::Disconnect => {
                    path.is_none()
                        && active.is_none()
                        && !now.summary.is_active
                        && now.route(Action::Connect).is_ok()
                }
                _ => false,
            }
        }
    }
}

async fn finish(
    manager: &impl Manager,
    change: &Change,
    old: &Observation,
    reply: Result<Option<String>, Issue>,
) -> Result<Receipt, Issue> {
    // Some adapters lose carrier momentarily during teardown. This budget
    // covers only readback after a successful reply. Never retry the write.
    let mut settling_from = None;
    let mut torn_reads = 0;
    loop {
        // ActiveConnection, Device.State and the primary path are not one
        // bus snapshot. During a transition the two network reads in
        // selected() can disagree. Only after a positive runtime reply
        // resample on the pinned owner. Never resubmit the action, choose
        // a different profile or relax the final readback checks.
        let next = match timeout(READ, manager.observe(&change.before)).await {
            Ok(Ok(sample)) => sample,
            Ok(Err(Issue::Changed | Issue::Transition))
                if reply.is_ok() && change.may_route_traffic() && torn_reads < 5 =>
            {
                torn_reads += 1;
                tokio::time::sleep(Duration::from_millis(120)).await;
                continue;
            }
            _ => return Err(Issue::Unverified),
        };
        let path = match &reply {
            Ok(value) => value.as_deref(),
            Err(reason) => {
                if matches!(
                    reason,
                    Issue::Timeout | Issue::Unavailable | Issue::Unverified
                ) {
                    return Err(Issue::Unverified);
                }
                if next.profile == change.before
                    || matches!(
                        reason,
                        Issue::Changed | Issue::Permission | Issue::Cancelled
                    )
                {
                    return Err(*reason);
                }
                return Err(Issue::Unverified);
            }
        };
        if verified(change, old, &next, path) {
            let inverse = change.action.reverse();
            let reverse = next.profile.route(inverse).map_err(|_| Issue::Unverified)?;
            let evidence = match capture(manager, &next, &reverse).await {
                Ok(result) => result,
                // The plugin can publish its own state after the generic
                // active object. Give it time, without reissuing the call.
                Err(Issue::Transition)
                    if change.action == Action::Connect && change.tunnel.is_some() =>
                {
                    tokio::time::sleep(Duration::from_millis(400)).await;
                    continue;
                }
                Err(_) => return Err(Issue::Unverified),
            };
            if !evidence.inverse_of(change) {
                return Err(Issue::Unverified);
            }
            let updated_on_connect = activation_revision(change, &next.profile, &old.settings);
            if change.may_route_traffic() {
                let stable = manager
                    .observe(&next.profile)
                    .await
                    .map_err(|_| Issue::Unverified)?;
                if stable.profile != next.profile
                    || !policy::same_runtime_profile(&next.settings, &stable.settings)
                {
                    return Err(Issue::Unverified);
                }
                if updated_on_connect {
                    // A reconnect or reapply between the two samples must
                    // never yield a receipt for the replacement endpoint.
                    let second = capture(manager, &stable, &reverse)
                        .await
                        .map_err(|_| Issue::Unverified)?;
                    if second.tunnel != evidence.tunnel || second.binding != evidence.binding {
                        return Err(Issue::Unverified);
                    }
                }
            }
            return Ok(Receipt {
                updated_on_connect,
                current: next.profile,
                inverse,
                binding: evidence.binding,
                tunnel: evidence.tunnel,
            });
        }
        let now = &next.profile;
        let previous = &change.before;
        if matches!(change.action, Action::Automatic(_))
            || (now.identity != previous.identity
                && !(activation_revision(change, now, &old.settings)
                    && now.identity.same_target(&previous.identity)
                    && policy::same_runtime_profile(&old.settings, &next.settings)))
            || now.summary.uuid != previous.summary.uuid
            || !previous.network.same_outside(&now.network, previous)
            || now.blocked.is_some()
        {
            return Err(Issue::Unverified);
        }
        let active = now
            .network
            .activity(&now.identity.profile, &now.summary.uuid)
            .map_err(|_| Issue::Unverified)?;
        match change.action {
            Action::Connect
                if path.is_some()
                    && active.is_none_or(|a| a.state == 1 && Some(a.path.as_str()) == path) => {}
            Action::Disconnect
                if path.is_none()
                    && active.is_none()
                    && match &change.route {
                        Route::Direct(link) => link.settling(&now.network.devices),
                        // The active path can disappear just before NM
                        // removes its WireGuard software device.
                        Route::Tunnel { device, .. }
                            if previous.summary.conn_type == "wireguard" =>
                        {
                            now.network.devices.iter().any(|d| {
                                d.path == *device
                                    && d.kind == 29
                                    && d.active == "/"
                                    && d.managed
                                    && previous.identity.interface.as_deref()
                                        == Some(d.name.as_str())
                                    && matches!(d.state, 20 | 110)
                            })
                        }
                        _ => false,
                    }
                    && policy::same_runtime_profile(&old.settings, &next.settings)
                    && settling_from
                        .get_or_insert_with(tokio::time::Instant::now)
                        .elapsed()
                        < Duration::from_secs(5) => {}
            Action::Disconnect
                if path.is_none()
                    && active.is_some_and(|a| {
                        matches!(a.state, 2..=4)
                            && previous
                                .network
                                .activity(&now.identity.profile, &now.summary.uuid)
                                .ok()
                                .flatten()
                                .is_some_and(|old| old.path == a.path)
                    }) => {}
            _ => return Err(Issue::Unverified),
        }
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
}
