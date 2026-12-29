//! Authority depends on exact loaded identities, all aliases, protected
//! session relationships, stable state, and a verified install inverse.
//! Both the graphical caller and the privileged verifier call check().

use super::{ServiceError, Snapshot, SystemdUnitAction, Target};

pub const PROTECTED_CRITICAL_SYSTEM_TIMERS: &[&str] = &[
    "systemd-tmpfiles-clean.timer",
    "shadow.timer",
    "archlinux-keyring-wkd-sync.timer",
];

pub fn template_name(unit: &str) -> Option<String> {
    let (base, kind) = unit.rsplit_once('.')?;
    let (prefix, instance) = base.split_once('@')?;
    (!prefix.is_empty() && !instance.is_empty()).then(|| format!("{prefix}@.{kind}"))
}

/// Strictly validate a systemd unit name (`[a-zA-Z0-9._@-]`, non-empty, `<= 128` bytes,
/// no leading `-`/`.`/`@`, no trailing `.`, and no `..` traversal sequence).
pub fn is_valid_systemd_unit_name(unit: &str) -> bool {
    !unit.is_empty()
        && unit.len() <= 128
        && !unit.starts_with('-')
        && !unit.starts_with('.')
        && !unit.starts_with('@')
        && !unit.ends_with('.')
        && !unit.contains("..")
        && unit
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '@'))
}

/// Separate "foo@instance" from "foo". Guard the stem before applying any
/// service suffix inference. The mutation API subsequently requires an exact name.
fn service_stem(unit: &str) -> Option<&str> {
    let stem = unit
        .strip_suffix(".service")
        .or_else(|| (!unit.contains('.')).then_some(unit))?;
    Some(stem.split_once('@').map_or(stem, |(base, _)| base))
}

pub fn is_restart_fatal_system_unit(unit: &str) -> bool {
    let unit = unit.trim();
    if let Some(socket) = unit.strip_suffix(".socket") {
        return matches!(socket, "dbus" | "dbus-broker");
    }
    if unit.starts_with("user@") || unit.starts_with("user-runtime-dir@") {
        return service_stem(unit).is_some();
    }
    matches!(
        service_stem(unit),
        Some(
            "dbus"
                | "dbus-broker"
                | "systemd-logind"
                | "greetd"
                | "display-manager"
                | "ly"
                | "lightdm"
                | "gdm"
                | "sddm"
                | "lxdm"
        )
    )
}

/// Never let ordinary service, package or timer controls mutate a listener
/// or restart a sharing portal. Inspect actual manager aliases too. Only the
/// dedicated card can prepare the two package-owned system services below.
pub fn requires_remote_review(unit: &str, user: bool) -> bool {
    let Some((stem, "service" | "socket" | "timer")) = unit.rsplit_once('.') else {
        return false;
    };
    let base = stem.split_once('@').map_or(stem, |(base, _)| base);
    if user {
        base == "xdg-desktop-portal"
            || base.starts_with("xdg-desktop-portal-")
            || base == "plasma-xdg-desktop-portal-kde"
    } else {
        matches!(base, "ssh" | "sshd" | "tailscaled")
    }
}

fn remote_policy(
    target: &Target,
    action: SystemdUnitAction,
    view: &Snapshot,
) -> Result<(), ServiceError> {
    let affected = |name: &str| requires_remote_review(name, target.user);
    if view.trigger_service.as_deref().is_some_and(affected) {
        return Err(ServiceError::Protected);
    }
    if !affected(&target.unit) && !view.names.iter().any(|n| affected(n)) {
        return Ok(());
    }
    let allowed = match (target.user, target.unit.as_str(), target.package.as_deref()) {
        (false, "sshd.service", Some("openssh")) => view
            .names
            .iter()
            .all(|n| matches!(n.as_str(), "sshd.service" | "ssh.service")),
        (false, "tailscaled.service", Some("tailscale")) => {
            view.names.len() == 1 && view.names.contains("tailscaled.service")
        }
        _ => false,
    };
    // The privileged verifier runs this policy again after authorization.
    // An administrator's drop-in might replace ExecStart or the KillMode.
    if !allowed
        || !view.names.contains(&target.unit)
        || !view.additions.is_empty()
        || view.triggered
        || view.oneshot
        || action == SystemdUnitAction::Restart
        || !matches!(
            (view.status.active.as_str(), view.status.sub_state.as_str()),
            ("active", "running") | ("inactive", "dead")
        )
    {
        return Err(ServiceError::Protected);
    }
    Ok(())
}

pub fn is_protected_critical_system_unit(unit: &str) -> bool {
    let unit = unit.trim();
    is_restart_fatal_system_unit(unit)
        || matches!(
            unit,
            "systemd-journald.socket"
                | "systemd-journald-dev-log.socket"
                | "systemd-journald-audit.socket"
                | "systemd-udevd-control.socket"
                | "systemd-udevd-kernel.socket"
        )
        || matches!(
            service_stem(unit),
            Some(
                "systemd-journald"
                    | "systemd-udevd"
                    | "systemd-networkd"
                    | "systemd-resolved"
                    | "polkit"
            )
        )
        || service_stem(unit).is_some_and(|name| name.eq_ignore_ascii_case("networkmanager"))
}

pub fn protects_session(unit: &str, user: bool, action: SystemdUnitAction) -> bool {
    use SystemdUnitAction::*;
    let stem = service_stem(unit);
    // These are command-style units, not software switches. "Start" itself would
    // request a machine/session transition outside the reviewed service operation.
    if matches!(
        stem,
        Some(
            "systemd-halt"
                | "systemd-poweroff"
                | "systemd-reboot"
                | "systemd-soft-reboot"
                | "systemd-kexec"
                | "systemd-exit"
                | "systemd-suspend"
                | "systemd-hibernate"
                | "systemd-hybrid-sleep"
                | "systemd-suspend-then-hibernate"
                | "systemd-offline-update"
                | "systemd-system-update-cleanup"
                | "systemd-sysupdate-reboot"
        )
    ) {
        return true;
    }
    if !user
        && PROTECTED_CRITICAL_SYSTEM_TIMERS.contains(&unit.trim())
        && matches!(action, Stop | Disable | Restart)
    {
        return true;
    }
    if user {
        let core = matches!(stem, Some("dbus" | "dbus-broker" | "niri" | "niri-session"))
            || matches!(unit, "dbus.socket" | "dbus-broker.socket");
        return match action {
            Stop | Disable => core || stem == Some("niridesk-shell"),
            Restart => core,
            _ => false,
        };
    }
    match action {
        Stop | Disable => is_protected_critical_system_unit(unit),
        Restart => is_restart_fatal_system_unit(unit),
        _ => false,
    }
}

/// Pure precheck for the UI and for *all* names observed in a live manager response.
/// A positive decision is never authorization: the transaction still validates identity.
pub fn check_service_action(
    unit: &str,
    user: bool,
    action: SystemdUnitAction,
) -> Result<(), ServiceError> {
    if !is_valid_systemd_unit_name(unit) {
        return Err(ServiceError::Invalid);
    }
    if protects_session(unit, user, action) {
        return Err(ServiceError::Protected);
    }
    let (stem, kind) = unit.rsplit_once('.').ok_or(ServiceError::Invalid)?;
    if !matches!(kind, "service" | "timer" | "socket") {
        return Err(ServiceError::Invalid);
    }
    if stem.ends_with('@') {
        return Err(ServiceError::Template);
    }
    Ok(())
}

pub fn check(
    target: &Target,
    action: SystemdUnitAction,
    view: &Snapshot,
) -> Result<(), ServiceError> {
    use SystemdUnitAction::*;
    check_service_action(&target.unit, target.user, action)?;
    remote_policy(target, action, view)?;
    super::firewall::check(target, action, view)?;
    super::container::check(target, action, view)?;
    if view.names.iter().any(|name| {
        protects_session(name, target.user, action)
            || (action.permanent() && protects_session(name, target.user, Disable))
    }) {
        return Err(ServiceError::Protected);
    }
    if view.pending {
        return Err(ServiceError::Busy);
    }
    let start = matches!(action, Start | Restart);
    let stop = matches!(action, Stop | Restart);
    // An autostart link can perform the same indirect activation on the
    // next boot. Keep manual-start capability separate and still allow
    // removing a link without stopping or starting anything right now.
    if ((start || action == Enable) && view.unsafe_start) || (stop && view.unsafe_stop) {
        return Err(ServiceError::Protected);
    }
    if (start && !view.can_start) || (stop && !view.can_stop) {
        return Err(ServiceError::Manual);
    }
    if action.permanent() {
        let proof = view.install.as_ref().ok_or(ServiceError::Fixed)?;
        if proof.enabled == (action == Enable) {
            return Err(ServiceError::Changed);
        }
    } else if (action == Start && view.status.active == "active")
        || (action == Stop && view.status.active != "active")
    {
        return Err(ServiceError::Changed);
    }
    Ok(())
}
