//! UFW's saved tuple format, IPv4/IPv6 separation and order-preserving undo.
//! Never trust a display row number. Only canonical unqualified inbound rules
//! have a lossless inverse. UFW rewrites its user file when changing a rule,
//! so unsupported tuples, custom iptables fragments and partial reads fail shut.
//! Reads are unprivileged, bounded and confined to the UFW configuration paths.

use std::path::Path;

use super::rules_parse::{FirewallBackendKind, MAX_FIREWALL_RULES, parse_ufw_user_rules};
use super::transaction::{Edit, FirewallIssue, FirewallScope, FirewallView, Port, ScopeData};
use crate::fs_safe::read_string_bounded_strict;

pub(super) const MAX_UFW_RULES_BYTES: usize = 512 * 1024;

pub(super) fn setting(path: &Path, key: &str) -> Result<bool, FirewallIssue> {
    let raw =
        read_string_bounded_strict(path, 64 * 1024, true).map_err(|_| FirewallIssue::Unreadable)?;
    let mut matches = raw.lines().filter_map(|line| {
        let (k, value) = line.split('#').next()?.split_once('=')?;
        (k.trim() == key).then_some(value.trim())
    });
    match (matches.next(), matches.next()) {
        (Some("yes" | "\"yes\"" | "'yes'"), None) => Ok(true),
        (Some("no" | "\"no\"" | "'no'"), None) => Ok(false),
        _ => Err(FirewallIssue::Unreadable),
    }
}

pub(super) fn read_view(
    ufw: &Path,
    defaults: &Path,
    started: bool,
) -> Result<FirewallView, FirewallIssue> {
    let active = setting(&ufw.join("ufw.conf"), "ENABLED")?;
    let ipv6 = setting(defaults, "IPV6")?;
    let mut view = FirewallView {
        backend: FirewallBackendKind::Ufw,
        active: started && active,
        issue: (active && !started).then_some(FirewallIssue::Conflict),
        scopes: Vec::new(),
    };
    for (scope, name) in [
        (FirewallScope::Ipv4, "user.rules"),
        (FirewallScope::Ipv6, "user6.rules"),
    ] {
        if scope == FirewallScope::Ipv6 && !ipv6 {
            continue;
        }
        let raw = read_string_bounded_strict(&ufw.join(name), MAX_UFW_RULES_BYTES, true);
        match raw
            .map_err(|_| FirewallIssue::Unreadable)
            .and_then(|raw| parse_scope(scope.clone(), &raw))
        {
            Ok((data, safe)) => {
                if !safe {
                    view.issue.get_or_insert(FirewallIssue::Protected);
                }
                view.scopes.push(data);
            }
            Err(_) => {
                view.issue = Some(FirewallIssue::Unreadable);
                view.scopes.push(ScopeData {
                    scope,
                    keys: vec![],
                    rows: vec![],
                });
            }
        }
    }
    Ok(view)
}

fn parse_scope(scope: FirewallScope, raw: &str) -> Result<(ScopeData, bool), FirewallIssue> {
    let (head, rest) = raw
        .split_once("### RULES ###\n")
        .ok_or(FirewallIssue::Unreadable)?;
    let (body, tail) = rest
        .split_once("### END RULES ###\n")
        .ok_or(FirewallIssue::Unreadable)?;
    if !head.starts_with("*filter\n") || tail.lines().last() != Some("COMMIT") {
        return Err(FirewallIssue::Unreadable);
    }
    let chain = if scope == FirewallScope::Ipv4 {
        "ufw"
    } else {
        "ufw6"
    };
    let mut safe =
        head.lines().skip(1).all(|l| {
            l.is_empty() || (l.starts_with(&format!(":{chain}-")) && l.ends_with(" - [0:0]"))
        }) && tail.lines().all(|l| {
            l.is_empty()
                || matches!(
                    l,
                    "COMMIT"
                        | "### LOGGING ###"
                        | "### END LOGGING ###"
                        | "### RATE LIMITING ###"
                        | "### END RATE LIMITING ###"
                )
                || l.strip_prefix(&format!("-A {chain}-"))
                    .is_some_and(|suffix| {
                        let name = suffix.split_ascii_whitespace().next().unwrap_or("");
                        name.contains("logging-")
                            || matches!(name, "user-limit" | "user-limit-accept")
                    })
        });
    let mut keys = Vec::new();
    let mut expected = None;
    for line in body.lines().filter(|l| !l.is_empty()) {
        if let Some(key) = line.strip_prefix("### tuple ### ") {
            if keys.len() >= MAX_FIREWALL_RULES {
                return Err(FirewallIssue::Unreadable);
            }
            safe &= expected.is_none();
            expected = canonical_line(&scope, key, chain);
            safe &= expected.is_some();
            keys.push(key.to_owned());
        } else {
            safe &= expected.take().as_deref() == Some(line);
        }
    }
    Ok((from_keys(scope, keys)?, safe && expected.is_none()))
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

fn canonical_line(scope: &FirewallScope, key: &str, chain: &str) -> Option<String> {
    let plain = match key.split_once(" comment=") {
        Some((plain, hex))
            if !hex.is_empty()
                && hex.len().is_multiple_of(2)
                && hex.bytes().all(|b| b.is_ascii_hexdigit()) =>
        {
            plain
        }
        _ => key,
    };
    let (port, action) = spec(scope, plain)?;
    let destination = if port.first == port.last {
        "--dport"
    } else {
        "-m multiport --dports"
    };
    let jump = if action == "allow" { "ACCEPT" } else { "DROP" };
    Some(format!(
        "-A {chain}-user-input -p {} {destination} {} -j {jump}",
        port.proto,
        port.number(':')
    ))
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

fn args(
    scope: &FirewallScope,
    action: &str,
    port: Port<'_>,
    delete: bool,
    position: Option<usize>,
) -> Vec<String> {
    let mut args = vec!["ufw".to_owned()];
    if delete {
        args.push("delete".into());
    } else if let Some(pos) = position {
        args.extend(["insert".into(), pos.to_string()]);
    }
    // "any" for both endpoints would change *both* families. An explicit
    // source network makes the inverse operate on the very same IP family.
    args.extend(
        [
            action,
            "in",
            "proto",
            port.proto,
            "from",
            address(scope),
            "to",
            "any",
            "port",
        ]
        .map(str::to_owned),
    );
    args.push(port.number(':'));
    args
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
            argv: args(scope, action, port, false, None),
            inverse: args(scope, action, port, true, None),
        },
        key,
    )
}

pub(super) fn remove_rule(
    scope: &ScopeData,
    row: usize,
    offset: usize,
) -> Result<Edit, FirewallIssue> {
    let (port, action) = spec(&scope.scope, &scope.keys[row]).ok_or(FirewallIssue::Protected)?;
    ensure_distinct(&scope.keys, port, Some(row))?;
    // UFW counts IPv4 entries first. Only an insertion into a fully re-checked
    // snapshot needs the original position. A deletion always uses exact argv.
    let position = (row + 1 < scope.keys.len()).then_some(offset + row + 1);
    Ok(Edit {
        adding: false,
        argv: args(&scope.scope, action, port, true, None),
        inverse: args(&scope.scope, action, port, false, position),
    })
}
