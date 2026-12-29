//! Service ownership for firewall managers. Runtime UFW commands also
//! change its ENABLED policy, so systemd may only adjust UFW startup links.
//! Protect aliases, instances and scheduled activations regardless of which
//! screen issued a request. Firewall rules never pass this service API.

use super::{ServiceError, Snapshot, SystemdUnitAction, Target};

pub const FIREWALL_MANAGERS: &[&str] = &[
    "ufw.service",
    "firewalld.service",
    "nftables.service",
    "iptables.service",
    "ip6tables.service",
    "ebtables.service",
    "ipset.service",
    "arptables.service",
    "ferm.service",
    "shorewall.service",
    "shorewall6.service",
    "netfilter-persistent.service",
    "iptables-restore.service",
    "ip6tables-restore.service",
    "firehol.service",
];

const DAEMON_ALIAS: &str = "dbus-org.fedoraproject.FirewallD1.service";

pub fn requires_firewall_review(unit: &str, user: bool) -> bool {
    if user {
        return false;
    }
    let Some((stem, "service" | "socket" | "timer")) = unit.rsplit_once('.') else {
        return false;
    };
    let base = stem.split_once('@').map_or(stem, |(base, _)| base);
    FIREWALL_MANAGERS
        .iter()
        .chain([&DAEMON_ALIAS])
        .any(|n| n.strip_suffix(".service") == Some(base))
}

pub fn firewall_target(target: &Target, action: SystemdUnitAction) -> bool {
    !target.user
        && match (target.unit.as_str(), target.package.as_deref()) {
            ("ufw.service", Some("ufw")) => action.permanent(),
            ("firewalld.service", Some("firewalld")) => action != SystemdUnitAction::Restart,
            _ => false,
        }
}

pub(super) fn check(
    target: &Target,
    action: SystemdUnitAction,
    view: &Snapshot,
) -> Result<(), ServiceError> {
    let protected = |name: &str| requires_firewall_review(name, target.user);
    if view.trigger_service.as_deref().is_some_and(protected) {
        return Err(ServiceError::Protected);
    }
    if !protected(&target.unit) && !view.names.iter().any(|n| protected(n)) {
        return Ok(());
    }
    let daemon = target.unit == "firewalld.service";
    let active = if daemon { "running" } else { "exited" };
    let state = (&*view.status.active, &*view.status.sub_state);
    // An unexpected drop-in, template, activation path or service type
    // changes the meaning of start/stop. Never attempt to repair the unit.
    if !firewall_target(target,action)
        || !view.names.contains(&target.unit)
        || view.names.iter().any(|n|n!=&target.unit&&!(daemon&&n==DAEMON_ALIAS))
        || !view.additions.is_empty() || view.triggered || view.trigger_service.is_some()
        // Snapshot marks only non-retained one-shots. The packaged UFW
        // remains active (exited) after successful startup.
        || view.oneshot
        || (state!=("active",active)&&state!=("inactive","dead"))
        || !matches!(view.status.enablement.as_str(),"enabled"|"disabled")
    {
        return Err(ServiceError::Protected);
    }
    Ok(())
}
