//! Pure-Rust parsers for `ufw` (`status numbered` & `user{,6}.rules`) and `firewalld`
//! (`--list-ports`) firewall rule snapshots.
//!
//! - **What this file owns**: `FirewallBackendKind`, `FirewallPortRule`, `FirewallRulesSnapshot`,
//!   `parse_ufw_status_numbered`, `parse_ufw_user_rules`, and `parse_firewalld_list_ports`.
//! - **Explicitly does NOT touch**: Filesystem reads, subprocesses, or Polkit elevation
//!   (`probe_and_polkit`).
//! - **Safety bounds**: Zero panics on malformed/truncated rule text; skips invalid rows cleanly.

use serde::{Deserialize, Serialize};

/// Host firewall implementation detected on the Arch Linux machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FirewallBackendKind {
    Ufw,
    Firewalld,
    None,
}

/// Individual host firewall port rule entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FirewallPortRule {
    pub rule_num: Option<u32>,
    pub target: String,
    pub action: String,
    pub from: String,
}

/// Unified host firewall state and port rules snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FirewallRulesSnapshot {
    pub backend: FirewallBackendKind,
    pub active: bool,
    pub rules: Vec<FirewallPortRule>,
}

fn split_ufw_rule_columns(rest: &str) -> Option<(String, String, String)> {
    const ACTIONS: &[&str] = &[
        "ALLOW IN",
        "DENY IN",
        "REJECT IN",
        "LIMIT IN",
        "ALLOW OUT",
        "DENY OUT",
        "REJECT OUT",
        "LIMIT OUT",
        "ALLOW FWD",
        "DENY FWD",
        "REJECT FWD",
        "LIMIT FWD",
        "ALLOW",
        "DENY",
        "REJECT",
        "LIMIT",
    ];

    // Strip optional trailing inline `# comment`.
    let clean = match rest.find(" #") {
        Some(idx) => rest[..idx].trim_end(),
        None => rest.trim(),
    };

    for &act in ACTIONS {
        let mut search_from = 0usize;
        while let Some(rel_idx) = clean[search_from..].find(act) {
            let idx = search_from + rel_idx;
            let after_idx = idx + act.len();
            let left_ok = idx > 0 && clean[..idx].ends_with(char::is_whitespace);
            let right_ok = after_idx == clean.len()
                || clean[after_idx..].starts_with(char::is_whitespace);
            if left_ok && right_ok {
                let target = clean[..idx].trim().to_string();
                let from = clean[after_idx..].trim().to_string();
                if !target.is_empty() {
                    return Some((target, act.to_string(), from));
                }
            }
            search_from = after_idx;
        }
    }

    // Fallback for uncommon actions (e.g. AUDIT) aligned by 2+ whitespace gaps.
    let cols: Vec<&str> = clean
        .split("  ")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if cols.len() >= 3 {
        return Some((
            cols[0].to_string(),
            cols[1].to_string(),
            cols[2..].join(" "),
        ));
    }
    None
}

/// Parse `ufw status numbered` output into a [`FirewallRulesSnapshot`].
pub fn parse_ufw_status_numbered(raw: &str) -> FirewallRulesSnapshot {
    let mut active = false;
    let mut rules = Vec::new();

    for raw_line in raw.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(status_val) = line
            .strip_prefix("Status:")
            .or_else(|| line.strip_prefix("status:"))
        {
            let st = status_val.trim().to_ascii_lowercase();
            active = st == "active";
            continue;
        }
        if let Some(after_open) = line.strip_prefix('[')
            && let Some((num_str, rest)) = after_open.split_once(']')
            && let Ok(rule_num) = num_str.trim().parse::<u32>()
            && let Some((target, action, from)) = split_ufw_rule_columns(rest.trim())
        {
            rules.push(FirewallPortRule {
                rule_num: Some(rule_num),
                target,
                action,
                from,
            });
        }
    }

    FirewallRulesSnapshot {
        backend: FirewallBackendKind::Ufw,
        active,
        rules,
    }
}

fn parse_ufw_tuple_lines(
    raw: &str,
    is_v6: bool,
    next_num: &mut u32,
    out: &mut Vec<FirewallPortRule>,
) {
    for raw_line in raw.lines() {
        let line = raw_line.trim();
        let Some(tuple_body) = line.strip_prefix("### tuple ### ") else {
            continue;
        };
        let toks: Vec<&str> = tuple_body.split_whitespace().collect();
        if toks.len() < 6 {
            continue;
        }
        let action_spec = toks[0];
        let proto = toks[1];
        let dport = toks[2];
        let dst = toks[3];
        let _sport = toks[4];
        let src = toks[5];

        let mut iface_dir: Option<&str> = None;
        let mut iface_name: Option<&str> = None;
        for &tok in &toks[6..] {
            if tok.starts_with("comment=") {
                break;
            }
            if let Some(dev) = tok.strip_prefix("in_") {
                iface_dir = Some("IN");
                if !dev.is_empty() {
                    iface_name = Some(dev);
                }
            } else if let Some(dev) = tok.strip_prefix("out_") {
                iface_dir = Some("OUT");
                if !dev.is_empty() {
                    iface_name = Some(dev);
                }
            } else if tok == "in" {
                iface_dir = Some("IN");
            } else if tok == "out" {
                iface_dir = Some("OUT");
            }
        }

        let (base_action, is_route) = if let Some(rest) = action_spec.strip_prefix("route:") {
            (rest, true)
        } else {
            (action_spec, false)
        };
        let dir_label = if is_route {
            "FWD"
        } else {
            iface_dir.unwrap_or("IN")
        };
        let action = format!("{} {dir_label}", base_action.to_ascii_uppercase());

        let mut target = if dport == "any" {
            "Anywhere".to_string()
        } else if proto == "any" {
            dport.to_string()
        } else {
            format!("{dport}/{proto}")
        };
        if dst != "0.0.0.0/0" && dst != "::/0" && dst != "any" {
            if target == "Anywhere" {
                target = dst.to_string();
            } else {
                target = format!("{dst} {target}");
            }
        }
        if let Some(dev) = iface_name {
            target.push_str(&format!(" on {dev}"));
        }
        if is_v6 {
            target.push_str(" (v6)");
        }

        let from = if src == "0.0.0.0/0" || src == "::/0" || src == "any" {
            if is_v6 {
                "Anywhere (v6)".to_string()
            } else {
                "Anywhere".to_string()
            }
        } else {
            src.to_string()
        };

        out.push(FirewallPortRule {
            rule_num: Some(*next_num),
            target,
            action,
            from,
        });
        *next_num = next_num.saturating_add(1);
    }
}

/// Parse unprivileged world-readable `/etc/ufw/user.rules` and `/etc/ufw/user6.rules`
/// `### tuple ###` headers in exact `ufw status numbered` ordering (IPv4 first, then IPv6).
pub fn parse_ufw_user_rules(
    v4_raw: &str,
    v6_raw: &str,
    active: bool,
) -> FirewallRulesSnapshot {
    let mut rules = Vec::new();
    let mut next_num = 1_u32;
    parse_ufw_tuple_lines(v4_raw, false, &mut next_num, &mut rules);
    parse_ufw_tuple_lines(v6_raw, true, &mut next_num, &mut rules);
    FirewallRulesSnapshot {
        backend: FirewallBackendKind::Ufw,
        active,
        rules,
    }
}

/// Parse `firewall-cmd --list-ports` whitespace-separated output (e.g. `"22/tcp 443/tcp"`).
pub fn parse_firewalld_list_ports(raw: &str) -> Vec<FirewallPortRule> {
    raw.split_whitespace()
        .filter(|tok| {
            if let Some((port, proto)) = tok.split_once('/') {
                !port.is_empty() && !proto.is_empty()
            } else {
                false
            }
        })
        .map(|tok| FirewallPortRule {
            rule_num: None,
            target: tok.to_string(),
            action: "ALLOW".to_string(),
            from: "Anywhere".to_string(),
        })
        .collect()
}
