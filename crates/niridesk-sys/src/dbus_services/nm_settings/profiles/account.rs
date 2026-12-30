//! Interpret the caller's NM permissions on the worker. Access to a profile
//! with a restricted ACL requires membership even if PolicyKit allows
//! modifying system profiles. Leave final authorization to NetworkManager.
//! The account and ACL never enter a display row or an undo receipt.

use super::super::access::allowed;
use super::{Issue, NmSettingsMap, policy::Access};
use std::collections::BTreeSet;

const CONTROL: &str = "org.freedesktop.NetworkManager.network-control";

fn valid(name: &str) -> bool {
    !name.is_empty() && !name.contains(':') && !name.chars().any(char::is_control)
}

/// Empty permissions grant access to all users. NM requires modify.own for
/// exactly one permitted user and modify.system for zero or several. Invalid
/// entries must never silently convert a restricted list into a public one.
pub(super) fn shared(access: &Access, map: &NmSettingsMap) -> Result<bool, Issue> {
    let meta = map.get("connection").ok_or(Issue::Incomplete)?;
    let Some(raw) = meta.get("permissions") else {
        return Ok(true);
    };
    let users = raw
        .try_clone()
        .ok()
        .and_then(|value| Vec::<String>::try_from(value).ok())
        .ok_or(Issue::Incomplete)?;
    if users.is_empty() {
        return Ok(true);
    }
    if users.len() > 512 {
        return Err(Issue::Incomplete);
    }
    let actor = access
        .actor
        .as_deref()
        .filter(|s| valid(s))
        .ok_or(Issue::Session)?;
    let mut seen = BTreeSet::new();
    for entry in &users {
        let raw = entry.strip_prefix("user:").ok_or(Issue::Incomplete)?;
        let name = raw.strip_suffix(':').unwrap_or(raw);
        if !valid(name) || !seen.insert(name) {
            return Err(Issue::Incomplete);
        }
    }
    if !seen.contains(actor) {
        return Err(Issue::Permission);
    }
    Ok(seen.len() != 1)
}

// Update2 carries a version id. NM checks this even after Polkit.
pub(super) fn can_modify(access: &Access, map: &NmSettingsMap) -> bool {
    allowed(&access.rights, Some(map))
}

// ActivateConnection and DeactivateConnection lack a version check.
// Keep them noninteractive and reject "auth" as well as "no".
pub(super) fn can_control(access: &Access) -> bool {
    access.rights.get(CONTROL).is_some_and(|v| v == "yes")
}

pub(super) fn identified(access: &Access) -> bool {
    access.actor.as_deref().is_some_and(valid)
}
