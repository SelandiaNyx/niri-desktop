//! Read-only inventory and compatibility paths. The administrator obtains
//! the same content version independently. Queries to an active manager
//! are pinned to its owner and cannot start a stopped firewall service.

use super::environment::Local;
use super::rules_parse::{
    FirewallBackendKind, FirewallPortRule, FirewallRulesSnapshot, MAX_FIREWALL_RULES,
    is_valid_firewalld_port_spec, is_valid_firewalld_service_name,
};
use super::transaction::{FirewallIssue, FirewallScope, FirewallView, ScopeData};
use super::ufw;
use crate::system_ops::SystemOpsError;
use niridesk_config::firewall::{self, Backend, Inspection, Rules};
use std::sync::Arc;

pub(super) fn zone_from_keys(
    scope: FirewallScope,
    keys: Vec<String>,
) -> Result<ScopeData, FirewallIssue> {
    let zone = match &scope {
        FirewallScope::Runtime(zone) | FirewallScope::Permanent(zone)
            if is_valid_firewalld_service_name(zone) =>
        {
            zone
        }
        _ => return Err(FirewallIssue::Unreadable),
    };
    if keys.len() > MAX_FIREWALL_RULES || keys.windows(2).any(|pair| pair[0] >= pair[1]) {
        return Err(FirewallIssue::Unreadable);
    }
    let mut rows = Vec::with_capacity(keys.len());
    for key in &keys {
        let valid = match key.strip_prefix("service:") {
            Some(name) => is_valid_firewalld_service_name(name),
            None => is_valid_firewalld_port_spec(key),
        };
        if !valid {
            return Err(FirewallIssue::Unreadable);
        }
        rows.push(FirewallPortRule {
            rule_num: None,
            target: key.clone(),
            action: "ALLOW".into(),
            from: zone.clone(),
        });
    }
    Ok(ScopeData { scope, keys, rows })
}

#[cfg(test)]
fn parse_zone(
    scope: FirewallScope,
    ports: &str,
    services: &str,
) -> Result<ScopeData, FirewallIssue> {
    let mut keys = Vec::new();
    for p in ports.split_ascii_whitespace() {
        if !is_valid_firewalld_port_spec(p) || keys.len() >= MAX_FIREWALL_RULES {
            return Err(FirewallIssue::Unreadable);
        }
        keys.push(p.to_owned());
    }
    for name in services.split_ascii_whitespace() {
        if !is_valid_firewalld_service_name(name) || keys.len() >= MAX_FIREWALL_RULES {
            return Err(FirewallIssue::Unreadable);
        }
        keys.push(format!("service:{name}"));
    }
    keys.sort_unstable();
    zone_from_keys(scope, keys)
}

fn zone_view(
    active: bool,
    results: impl IntoIterator<Item = Result<ScopeData, FirewallIssue>>,
) -> FirewallView {
    let mut view = FirewallView {
        backend: FirewallBackendKind::Firewalld,
        active,
        revision: String::new(),
        issue: None,
        scopes: Vec::new(),
    };
    for result in results {
        match result {
            Ok(scope) => view.scopes.push(scope),
            Err(issue) => view.issue = Some(issue),
        }
    }
    view
}

fn empty(backend: FirewallBackendKind, issue: Option<FirewallIssue>) -> FirewallView {
    FirewallView {
        backend,
        active: false,
        issue,
        scopes: Vec::new(),
        revision: String::new(),
    }
}

fn project(read: Inspection) -> Result<FirewallView, FirewallIssue> {
    let mut view = match read.rules {
        Rules::Ufw(data) => ufw::project(data)?,
        Rules::Firewalld(zone) => {
            let live = zone.running();
            let mut groups = Vec::new();
            // An empty runtime scope is an add-only action, not evidence
            // that no temporary rules exist. Only root can inspect them.
            if live {
                let keys = Vec::new();
                groups.push(zone_from_keys(
                    FirewallScope::Runtime(zone.name.clone()),
                    keys,
                ));
            }
            groups.push(zone_from_keys(
                FirewallScope::Permanent(zone.name),
                zone.saved,
            ));
            zone_view(live, groups)
        }
    };
    view.revision = read.revision;
    if !read.supported && view.issue.is_none() {
        view.issue = Some(FirewallIssue::Protected);
    }
    Ok(view)
}

fn observe() -> Result<FirewallView, FirewallIssue> {
    let mut io = Local::new();
    let managers = firewall::managers(&mut io)?;
    let backend = match managers.backend {
        Some(Backend::Ufw) => FirewallBackendKind::Ufw,
        Some(Backend::Firewalld) => FirewallBackendKind::Firewalld,
        None => FirewallBackendKind::None,
    };
    if managers.conflict {
        return Ok(empty(backend, Some(FirewallIssue::Conflict)));
    }
    if backend == FirewallBackendKind::None {
        return Ok(empty(backend, None));
    }
    let inventory = match Inspection::read(&mut io, managers.clone()) {
        Ok(read) => read,
        Err(error) => return Ok(empty(backend, Some(error.into()))),
    };
    let mut view = project(inventory)?;
    if let Err(issue) = firewall::verify_daemon(&mut io, &managers, false)
        .map_err(FirewallIssue::from)
        .and_then(|()| io.remote())
    {
        view.issue.get_or_insert(issue);
    }
    if !crate::polkit::config_helper_available() {
        view.issue.get_or_insert(FirewallIssue::Denied);
    }
    Ok(view)
}

/// All process and file work runs off the GUI thread, without elevation.
pub async fn probe_firewall_view() -> FirewallView {
    tokio::task::spawn_blocking(observe)
        .await
        .unwrap_or(Err(FirewallIssue::Unreadable))
        .unwrap_or_else(|issue| empty(FirewallBackendKind::None, Some(issue)))
}

/// Compatibility display snapshot for callers that do not edit rules.
pub async fn probe_firewall_rules() -> FirewallRulesSnapshot {
    probe_firewall_view().await.legacy_snapshot()
}
/// Validate firewall port/protocol and build exact `pkexec` arguments for the target backend.
pub fn build_apply_firewall_port_rule_args(
    backend: FirewallBackendKind,
    port: u16,
    proto: &str,
    allow: bool,
) -> Result<Vec<String>, SystemOpsError> {
    if port == 0 {
        return Err(SystemOpsError::Validation(
            "firewall port must be between 1 and 65535".into(),
        ));
    }
    if !matches!(proto, "tcp" | "udp") {
        return Err(SystemOpsError::Validation(format!(
            "invalid firewall protocol '{proto}' (expected 'tcp' or 'udp')"
        )));
    }

    let spec = format!("{port}/{proto}");
    match backend {
        FirewallBackendKind::Ufw => Ok(vec![
            "ufw".to_string(),
            if allow { "allow" } else { "deny" }.to_string(),
            spec,
        ]),
        FirewallBackendKind::Firewalld => {
            let flag = if allow {
                format!("--add-port={spec}")
            } else {
                format!("--remove-port={spec}")
            };
            Ok(vec!["firewall-cmd".into(), "--permanent".into(), flag])
        }
        FirewallBackendKind::None => Err(SystemOpsError::CommandFailed(
            "neither ufw nor firewalld is installed on this system".into(),
        )),
    }
}

/// Retain the historical signature but never authorize a mutable row number.
pub fn build_delete_ufw_rule_args(_: u32) -> Result<Vec<String>, SystemOpsError> {
    Err(SystemOpsError::Validation(
        "confirm an exact UFW rule and address family".into(),
    ))
}

/// Build validated `pkexec` arguments for removing a permanent `firewalld` port, port range, or service rule.
/// Accepts `"<port>/<tcp|udp>"`, `"<start>-<end>/<tcp|udp>"`, or `"service:<name>"`.
pub fn build_delete_firewalld_port_rule_args(target: &str) -> Result<Vec<String>, SystemOpsError> {
    let clean = target.trim();
    if let Some(svc) = clean.strip_prefix("service:") {
        if !is_valid_firewalld_service_name(svc) {
            return Err(SystemOpsError::Validation(format!(
                "invalid firewalld service name '{svc}'"
            )));
        }
        return Ok(vec![
            "firewall-cmd".into(),
            "--permanent".into(),
            "--remove-service".into(),
            svc.to_string(),
        ]);
    }
    let Some((port_s, proto)) = clean.split_once('/') else {
        return Err(SystemOpsError::Validation(format!(
            "invalid firewalld target '{clean}' (expected '<port>/<tcp|udp>', '<start>-<end>/<tcp|udp>', or 'service:<name>')"
        )));
    };
    let normalized_port = if let Some((lo_s, hi_s)) = port_s.split_once('-') {
        if hi_s.contains('-')
            || lo_s.is_empty()
            || hi_s.is_empty()
            || !lo_s.bytes().all(|b| b.is_ascii_digit())
            || !hi_s.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(SystemOpsError::Validation(format!(
                "invalid firewalld port range '{port_s}'"
            )));
        }
        let lo: u16 = lo_s.parse().map_err(|_| {
            SystemOpsError::Validation(format!("invalid firewalld range start '{lo_s}'"))
        })?;
        let hi: u16 = hi_s.parse().map_err(|_| {
            SystemOpsError::Validation(format!("invalid firewalld range end '{hi_s}'"))
        })?;
        if lo == 0 || hi == 0 || hi < lo {
            return Err(SystemOpsError::Validation(format!(
                "invalid firewalld port range '{port_s}'"
            )));
        }
        format!("{lo}-{hi}")
    } else {
        if port_s.is_empty() || !port_s.bytes().all(|b| b.is_ascii_digit()) {
            return Err(SystemOpsError::Validation(format!(
                "invalid firewalld port '{port_s}'"
            )));
        }
        let port: u16 = port_s.parse().map_err(|_| {
            SystemOpsError::Validation(format!("invalid firewalld port '{port_s}'"))
        })?;
        if port == 0 {
            return Err(SystemOpsError::Validation(format!(
                "invalid firewalld port '{port_s}'"
            )));
        }
        port.to_string()
    };
    if !matches!(proto, "tcp" | "udp") {
        return Err(SystemOpsError::Validation(format!(
            "invalid firewalld rule '{clean}' (expected proto tcp|udp)"
        )));
    }
    let flag = format!("--remove-port={normalized_port}/{proto}");
    Ok(vec!["firewall-cmd".into(), "--permanent".into(), flag])
}

/// The legacy API explicitly requests a saved firewalld rule. Never reload the
/// daemon or silently change the running copy of that rule.
pub async fn delete_firewalld_port_rule_via_polkit(target: &str) -> Result<(), SystemOpsError> {
    build_delete_firewalld_port_rule_args(target)?;
    let view = Arc::new(probe_firewall_view().await);
    let index = view
        .scopes()
        .position(|scope| matches!(scope, FirewallScope::Permanent(_)))
        .ok_or(FirewallIssue::Unreadable)?;
    let row = view
        .rows(index)
        .iter()
        .position(|r| r.target == target.trim())
        .ok_or(FirewallIssue::Stale)?;
    view.plan_remove(index, row)?.apply().await?;
    Ok(())
}

/// Legacy one-port API. If a dual-stack UFW host requires an address family
/// choice, callers must present the explicit scope chooser before elevation.
pub async fn apply_firewall_port_rule_via_polkit(
    port: u16,
    proto: &str,
    allow: bool,
) -> Result<(), SystemOpsError> {
    super::transaction::Port::new(port, port, proto)?;
    let view = Arc::new(probe_firewall_view().await);
    let index = match view.backend() {
        FirewallBackendKind::Ufw if view.scopes().count() == 1 => 0,
        FirewallBackendKind::Firewalld => view
            .scopes()
            .position(|scope| matches!(scope, FirewallScope::Permanent(_)))
            .ok_or(FirewallIssue::Unreadable)?,
        _ => return Err(FirewallIssue::Protected.into()),
    };
    view.plan_port(index, port, port, proto, allow)?
        .apply()
        .await?;
    Ok(())
}

/// Use FirewallView::plan_remove with the confirmed snapshot instead.
pub async fn delete_ufw_rule_via_polkit(rule_num: u32) -> Result<(), SystemOpsError> {
    build_delete_ufw_rule_args(rule_num).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_zone_results_are_read_only_and_keep_the_other_scope_visible() {
        let scope = FirewallScope::Runtime("work".into());
        let live = parse_zone(scope.clone(), "80/tcp 1000-1010/udp", "http").unwrap();
        let view = Arc::new(zone_view(true, [Ok(live), Err(FirewallIssue::Unreadable)]));
        assert_eq!(view.rows(0).len(), 3);
        assert_eq!(view.issue(), Some(FirewallIssue::Unreadable));
        assert!(!view.can_remove(0, 0));
        assert_eq!(
            view.plan_port(0, 443, 443, "tcp", true).unwrap_err(),
            FirewallIssue::Unreadable
        );
        for bad in ["-public", "home\u{202e}", "name;id", "zone with spaces", ""] {
            assert!(parse_zone(FirewallScope::Runtime(bad.into()), "80/tcp", "").is_err());
        }
        for (ports, services) in [
            ("1/tcp 1/tcp", ""),
            ("0/tcp", ""),
            ("service:ssh", ""),
            ("", "--bad"),
            ("", "http http"),
        ] {
            assert!(parse_zone(scope.clone(), ports, services).is_err());
        }
        assert!(parse_zone(scope, &"1/tcp ".repeat(MAX_FIREWALL_RULES + 1), "").is_err());
    }
}
