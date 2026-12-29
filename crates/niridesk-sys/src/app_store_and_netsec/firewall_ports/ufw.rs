//! UFW's saved tuple format, IPv4/IPv6 separation and order-preserving undo.
//! Never trust a display row number. Only canonical unqualified inbound rules
//! have a lossless inverse. UFW rewrites its user file when changing a rule,
//! so unsupported tuples, custom iptables fragments and partial reads fail shut.
//! Reads are unprivileged, bounded and confined to the UFW configuration paths.

use super::rules_parse::parse_ufw_user_rules;
use super::transaction::{Edit, FirewallIssue, FirewallScope, Port, ScopeData};
use super::{FirewallBackendKind, FirewallView};
use niridesk_config::firewall::ufw::Ufw;

#[cfg(test)]
pub(super) const MAX_UFW_RULES_BYTES: usize = niridesk_config::firewall::File::Ipv4.limit();

pub(super) fn project(data: Ufw) -> Result<FirewallView, FirewallIssue> {
    // This flag reflects the configuration. The helper compares the
    // privileged runtime report before and after every change.
    let mut view = FirewallView {
        backend: FirewallBackendKind::Ufw,
        revision: String::new(),
        active: data.enabled,
        issue: data.issue.map(Into::into),
        scopes: Vec::new(),
    };
    view.scopes.push(from_keys(FirewallScope::Ipv4, data.ipv4)?);
    if let Some(keys) = data.ipv6 {
        view.scopes.push(from_keys(FirewallScope::Ipv6, keys)?)
    }
    Ok(view)
}

pub(super) fn from_keys(
    scope: FirewallScope,
    keys: Vec<String>,
) -> Result<ScopeData, FirewallIssue> {
    let raw = keys
        .iter()
        .map(|k| format!("### tuple ### {k}\n"))
        .collect::<String>();
    let snapshot = match scope {
        FirewallScope::Ipv4 => parse_ufw_user_rules(&raw, "", true),
        FirewallScope::Ipv6 => parse_ufw_user_rules("", &raw, true),
        _ => return Err(FirewallIssue::Invalid),
    };
    if snapshot.rules.len() != keys.len() {
        return Err(FirewallIssue::Unreadable);
    }
    Ok(ScopeData {
        scope,
        keys,
        rows: snapshot.rules,
    })
}

fn address(scope: &FirewallScope) -> &'static str {
    if scope == &FirewallScope::Ipv6 {
        "::/0"
    } else {
        "0.0.0.0/0"
    }
}

pub(super) fn spec<'a>(scope: &FirewallScope, key: &'a str) -> Option<(Port<'a>, &'a str)> {
    let mut fields = key.split_ascii_whitespace();
    let action = fields.next()?;
    let proto = fields.next()?;
    let ports = fields.next()?;
    if !matches!(action, "allow" | "deny")
        || !fields.eq([address(scope), "any", address(scope), "in"])
    {
        return None;
    }
    let (first, last) = ports.split_once(':').unwrap_or((ports, ports));
    let port = Port::new(first.parse().ok()?, last.parse().ok()?, proto).ok()?;
    (port.number(':') == ports).then_some((port, action))
}

pub(super) fn ensure_distinct(
    keys: &[String],
    port: Port<'_>,
    skip: Option<usize>,
) -> Result<(), FirewallIssue> {
    for (i, key) in keys.iter().enumerate() {
        if skip == Some(i) {
            continue;
        }
        let mut fields = key.split_ascii_whitespace();
        let proto = fields.nth(1).ok_or(FirewallIssue::Protected)?;
        if proto != port.proto {
            continue;
        }
        let ports = fields.next().ok_or(FirewallIssue::Protected)?;
        let (lo, hi) = ports.split_once(':').unwrap_or((ports, ports));
        let lo = lo.parse::<u16>().map_err(|_| FirewallIssue::Protected)?;
        let hi = hi.parse::<u16>().map_err(|_| FirewallIssue::Protected)?;
        if lo <= port.last && hi >= port.first {
            return Err(FirewallIssue::Protected);
        }
    }
    Ok(())
}

pub(super) fn new_rule(scope: &FirewallScope, port: Port<'_>, allow: bool) -> (Edit, String) {
    let action = if allow { "allow" } else { "deny" };
    let any = address(scope);
    let key = format!(
        "{action} {} {} {any} any {any} in",
        port.proto,
        port.number(':')
    );
    (
        Edit {
            adding: true,
            position: None,
        },
        key,
    )
}

pub(super) fn remove_rule(
    scope: &ScopeData,
    row: usize,
    offset: usize,
) -> Result<Edit, FirewallIssue> {
    let (port, _) = spec(&scope.scope, &scope.keys[row]).ok_or(FirewallIssue::Protected)?;
    ensure_distinct(&scope.keys, port, Some(row))?;
    // UFW counts IPv4 entries first. Only an insertion into a fully re-checked
    // snapshot needs the original position. Deletion uses the exact tuple.
    let position = (row + 1 < scope.keys.len()).then_some(offset + row + 1);
    Ok(Edit {
        adding: false,
        position,
    })
}
