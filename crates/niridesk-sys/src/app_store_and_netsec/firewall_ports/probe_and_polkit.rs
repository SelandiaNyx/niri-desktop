//! Complete, unprivileged firewall reads and compatibility entry points.
//! Failed, truncated and invalid reads cannot authorize writes. Runtime and
//! permanent firewalld zones remain distinct. The transaction module is the
//! sole path to Polkit. Its direct argv never triggers a global daemon reload.

use std::path::Path;
use std::sync::Arc;

use crate::app_store_and_netsec::SHORT_PROBE_TIMEOUT;
use crate::cmd_env::{SessionEnvScope, sanitized_tokio_command};
use crate::polkit::run_command_output_bounded_async;
use crate::system_ops::SystemOpsError;

use super::environment::{self, Managers};
use super::rules_parse::{
    FirewallBackendKind, FirewallPortRule, FirewallRulesSnapshot, MAX_FIREWALL_RULES,
    is_valid_firewalld_port_spec, is_valid_firewalld_service_name,
};
use super::transaction::{FirewallIssue, FirewallScope, FirewallView, ScopeData};
use super::ufw;

async fn query(bin: &str, args: &[&str]) -> Result<String, FirewallIssue> {
    const LIMIT: usize = 256 * 1024;
    let mut cmd = sanitized_tokio_command(bin, SessionEnvScope::Minimal)
        .map_err(|_| FirewallIssue::Unreadable)?;
    cmd.args(args);
    let out = run_command_output_bounded_async(cmd, SHORT_PROBE_TIMEOUT, LIMIT + 1, bin)
        .await
        .map_err(|_| FirewallIssue::Unreadable)?;
    if !out.status.success() || out.stdout.len() > LIMIT {
        return Err(FirewallIssue::Unreadable);
    }
    String::from_utf8(out.stdout).map_err(|_| FirewallIssue::Unreadable)
}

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

async fn read_zone(
    bin: &str,
    zone: &str,
    saved: bool,
    active: bool,
) -> Result<ScopeData, FirewallIssue> {
    let flag = format!("--zone={zone}");
    let mut ports = vec![flag.as_str(), "--list-ports"];
    let mut services = vec![flag.as_str(), "--list-services"];
    if active && saved {
        ports.push("--permanent");
        services.push("--permanent");
    }
    let (ports, services) = tokio::join!(query(bin, &ports), query(bin, &services));
    let scope = if saved {
        FirewallScope::Permanent(zone.into())
    } else {
        FirewallScope::Runtime(zone.into())
    };
    parse_zone(scope, &ports?, &services?)
}

fn zone_view(
    active: bool,
    results: impl IntoIterator<Item = Result<ScopeData, FirewallIssue>>,
) -> FirewallView {
    let mut view = FirewallView {
        backend: FirewallBackendKind::Firewalld,
        active,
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

async fn read_firewalld(active: bool) -> Result<FirewallView, FirewallIssue> {
    let bin = if active {
        "firewall-cmd"
    } else {
        "firewall-offline-cmd"
    };
    let raw = query(bin, &["--get-default-zone"]).await?;
    let zone = raw.trim();
    if !is_valid_firewalld_service_name(zone) {
        return Err(FirewallIssue::Unreadable);
    }
    if active {
        let (runtime, saved) = tokio::join!(
            read_zone(bin, zone, false, true),
            read_zone(bin, zone, true, true)
        );
        Ok(zone_view(true, [runtime, saved]))
    } else {
        Ok(zone_view(false, [read_zone(bin, zone, true, false).await]))
    }
}

fn failed(backend: FirewallBackendKind, active: bool, issue: FirewallIssue) -> FirewallView {
    FirewallView {
        backend,
        active,
        scopes: vec![],
        issue: Some(issue),
    }
}

async fn read_view(managers: Managers) -> Result<FirewallView, FirewallIssue> {
    let active = managers.unit.running;
    let mut view = match managers.backend {
        FirewallBackendKind::Ufw => tokio::task::spawn_blocking(move || {
            ufw::read_view(Path::new("/etc/ufw"), Path::new("/etc/default/ufw"), active)
        })
        .await
        .map_err(|_| FirewallIssue::Unreadable)??,
        FirewallBackendKind::Firewalld => read_firewalld(active).await?,
        backend => FirewallView {
            backend,
            active,
            issue: None,
            scopes: vec![],
        },
    };
    if managers.conflict {
        view.issue = Some(FirewallIssue::Conflict);
    }
    Ok(view)
}

/// A probe may report a read-only reason alongside the rules it could safely
/// display. An empty rule list is authoritative only without an issue.
pub async fn probe_firewall_view() -> FirewallView {
    let Ok(Ok(managers)) = tokio::task::spawn_blocking(environment::managers).await else {
        return failed(FirewallBackendKind::None, false, FirewallIssue::Unreadable);
    };
    if managers.backend == FirewallBackendKind::None {
        return FirewallView {
            backend: managers.backend,
            active: false,
            scopes: vec![],
            issue: None,
        };
    }
    // Display remote-session restrictions before opening a dialog and repeat
    // the check on the mutation path, since sessions may start at any time.
    let (read, remote) = tokio::join!(
        read_view(managers),
        tokio::task::spawn_blocking(environment::guard_remote)
    );
    let mut view =
        read.unwrap_or_else(|issue| failed(managers.backend, managers.unit.running, issue));
    if let Err(issue) = remote.unwrap_or(Err(FirewallIssue::Unreadable)) {
        view.issue.get_or_insert(issue);
    }
    view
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
