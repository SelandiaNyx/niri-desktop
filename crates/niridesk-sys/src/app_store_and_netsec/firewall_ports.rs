//! Live Listening Port Inspector (`ss -H -tulpn`) & Unified Host Firewall (`ufw` / `firewalld`)
//! Rule Governance (`niridesk-sys`).
//!
//! - **What this file owns**:
//!   - `ListeningPortInfo` and `parse_ss_tulpn_output` / `probe_listening_ports` across IPv4, IPv6,
//!     wildcard binds, interface-scoped addresses, and `users:(("proc",pid=...))` metadata.
//!   - `FirewallBackendKind`, `FirewallPortRule`, `FirewallRulesSnapshot` and dynamic backend
//!     detection across `ufw`, `firewalld`, and unconfigured hosts.
//!   - Read-only rule probes (`parse_ufw_status_numbered`, `parse_ufw_user_rules`,
//!     `parse_firewalld_list_ports`, `probe_firewall_rules`) and validated Polkit rule builders
//!     and appliers (`apply_firewall_port_rule_via_polkit`, `delete_ufw_rule_via_polkit`).
//! - **Explicitly does NOT touch**: Package management (`catalog_store`, `repo_upgrade`), user
//!   accounts or greeter (`account_greeter`), NetworkManager DNS/WireGuard (`net_advanced`,
//!   `net_control`), or Studio UI panels.
//! - **Safety & fault-isolation boundaries**:
//!   - Read-only `probe_firewall_rules` NEVER spawns `pkexec`: when unprivileged under UFW, it parses
//!     world-readable `/etc/ufw/ufw.conf` and `/etc/ufw/user{,6}.rules` `### tuple ###` headers.
//!   - Rejects port `0`, protocols outside `["tcp", "udp"]`, and rule numbers `0` before any
//!     elevation occurs; firewalld updates pass the port flag via `$1` to avoid shell interpolation.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::net::IpAddr;
use std::path::Path;
use std::process::Stdio;

use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::resource_io::{SocketProtocol, SocketState, load_proc_net_socket_table_in};
use crate::system_ops::{SystemOpsError, parse_ufw_conf_enabled, systemctl_is_active};

use super::{POLKIT_SHORT_TIMEOUT, SHORT_PROBE_TIMEOUT, command_in_path, run_pkexec_strict};

const UFW_CONF_PATH: &str = "/etc/ufw/ufw.conf";
const UFW_USER_RULES_V4_PATH: &str = "/etc/ufw/user.rules";
const UFW_USER_RULES_V6_PATH: &str = "/etc/ufw/user6.rules";
const MAX_PORT_PROC_PIDS: usize = 2048;
const MAX_PORT_FDS_PER_PID: usize = 256;

/// Active listening TCP/UDP socket parsed from `ss -H -tulpn`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListeningPortInfo {
    pub proto: String,
    pub local_addr: String,
    pub port: u16,
    pub process_name: String,
    pub pid: Option<u32>,
    pub is_public_bind: bool,
}

fn is_public_bind_addr(raw_addr: &str) -> bool {
    let trimmed = raw_addr.trim().trim_start_matches('[').trim_end_matches(']');
    let host = trimmed.split('%').next().unwrap_or(trimmed);
    if host.is_empty() || host == "*" || host == "0.0.0.0" || host == "::" {
        return true;
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(v4) => !v4.is_loopback(),
            IpAddr::V6(v6) => {
                if v6.is_loopback() {
                    return false;
                }
                if let Some(mapped) = v6.to_ipv4_mapped() {
                    return !mapped.is_loopback();
                }
                true
            }
        };
    }
    !host.eq_ignore_ascii_case("localhost")
}

fn parse_ss_users_column(line: &str) -> (String, Option<u32>) {
    let Some(users_idx) = line.find("users:(") else {
        return (String::new(), None);
    };
    let tail = &line[users_idx + "users:(".len()..];

    let process_name = if let Some(q_start) = tail.find("(\"") {
        let after_q = &tail[q_start + 2..];
        if let Some(q_end) = after_q.find('"') {
            after_q[..q_end].to_string()
        } else {
            String::new()
        }
    } else {
        String::new()
    };

    let pid = tail.find("pid=").and_then(|pid_pos| {
        let digits_start = &tail[pid_pos + 4..];
        let end = digits_start
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(digits_start.len());
        digits_start[..end].parse::<u32>().ok()
    });

    (process_name, pid)
}

/// Parse `ss -H -tulpn` (or headered `ss -tulpn`) output cleanly across IPv4, IPv6 (`[::]:22`,
/// `:::8080`), wildcard `*:<port>`, interface-scoped addresses (`0.0.0.0%waydroid0:67`), and
/// `users:(("sshd",pid=123,fd=4))` process metadata.
pub fn parse_ss_tulpn_output(raw: &str) -> Vec<ListeningPortInfo> {
    let mut out = Vec::new();
    for raw_line in raw.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let mut cols = line.split_whitespace();
        let Some(netid) = cols.next() else {
            continue;
        };
        let proto = netid.to_ascii_lowercase();
        if proto != "tcp" && proto != "udp" {
            continue;
        }
        let _state = cols.next();
        let _recv_q = cols.next();
        let _send_q = cols.next();
        let Some(local_endpoint) = cols.next() else {
            continue;
        };
        let Some((addr_part, port_part)) = local_endpoint.rsplit_once(':') else {
            continue;
        };
        let Ok(port) = port_part.parse::<u16>() else {
            continue;
        };
        let local_addr = addr_part.to_string();
        let is_public_bind = is_public_bind_addr(&local_addr);
        let (process_name, pid) = parse_ss_users_column(line);

        out.push(ListeningPortInfo {
            proto,
            local_addr,
            port,
            process_name,
            pid,
            is_public_bind,
        });
    }
    out
}

fn split_proc_endpoint(endpoint: &str) -> (String, u16) {
    if let Some((addr, port_s)) = endpoint.rsplit_once(':')
        && let Ok(port) = port_s.parse::<u16>()
    {
        return (addr.to_string(), port);
    }
    (endpoint.to_string(), 0)
}

fn scan_socket_owners_in(proc_root: &Path) -> HashMap<u64, (u32, String)> {
    let mut owners = HashMap::new();
    let Ok(entries) = fs::read_dir(proc_root) else {
        return owners;
    };
    for entry in entries.flatten().take(MAX_PORT_PROC_PIDS) {
        let name = entry.file_name();
        let Some(pid_str) = name.to_str() else {
            continue;
        };
        if !pid_str.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(pid) = pid_str.parse::<u32>() else {
            continue;
        };
        let fd_dir = entry.path().join("fd");
        let Ok(fds) = fs::read_dir(&fd_dir) else {
            continue;
        };
        let mut comm: Option<String> = None;
        for fd_entry in fds.flatten().take(MAX_PORT_FDS_PER_PID) {
            let Ok(target) = fs::read_link(fd_entry.path()) else {
                continue;
            };
            let target_s = target.to_string_lossy();
            let Some(rest) = target_s.strip_prefix("socket:[") else {
                continue;
            };
            let Some(ino_s) = rest.strip_suffix(']') else {
                continue;
            };
            if let Ok(ino) = ino_s.parse::<u64>() {
                let proc_name = comm.get_or_insert_with(|| {
                    fs::read_to_string(entry.path().join("comm"))
                        .map(|s| s.trim().to_string())
                        .unwrap_or_default()
                });
                owners.entry(ino).or_insert_with(|| (pid, proc_name.clone()));
            }
        }
    }
    owners
}

/// Pure-Rust listening TCP/UDP socket inspector reading `proc_root/net/{tcp,tcp6,udp,udp6}`
/// and matching socket inodes against bounded `proc_root/<pid>/fd` symlinks (zero `ss` spawns).
pub fn probe_listening_ports_in(proc_root: &Path) -> Vec<ListeningPortInfo> {
    let table = load_proc_net_socket_table_in(proc_root);
    if table.is_empty() {
        return Vec::new();
    }
    let owners = scan_socket_owners_in(proc_root);
    let mut seen: HashSet<(String, String, u16, Option<u32>)> = HashSet::new();
    let mut out = Vec::new();

    for entry in table.values() {
        let is_listening = match entry.protocol {
            SocketProtocol::Tcp | SocketProtocol::Tcp6 => entry.state == SocketState::Listen,
            SocketProtocol::Udp | SocketProtocol::Udp6 => {
                matches!(entry.state, SocketState::Close | SocketState::Bound)
            }
        };
        if !is_listening {
            continue;
        }
        let (local_addr, port) = split_proc_endpoint(&entry.local_endpoint);
        if port == 0 {
            continue;
        }
        let proto = match entry.protocol {
            SocketProtocol::Tcp | SocketProtocol::Tcp6 => "tcp".to_string(),
            SocketProtocol::Udp | SocketProtocol::Udp6 => "udp".to_string(),
        };
        let (pid, process_name) = match owners.get(&entry.inode) {
            Some((p, n)) => (Some(*p), n.clone()),
            None => (None, String::new()),
        };
        let key = (proto.clone(), local_addr.clone(), port, pid);
        if !seen.insert(key) {
            continue;
        }
        let is_public_bind = is_public_bind_addr(&local_addr);
        out.push(ListeningPortInfo {
            proto,
            local_addr,
            port,
            process_name,
            pid,
            is_public_bind,
        });
    }
    out.sort_by(|a, b| {
        a.port
            .cmp(&b.port)
            .then_with(|| a.proto.cmp(&b.proto))
            .then_with(|| a.local_addr.cmp(&b.local_addr))
    });
    out
}

/// Probe live listening TCP/UDP ports purely from `/proc` without spawning `ss`.
pub async fn probe_listening_ports() -> Vec<ListeningPortInfo> {
    tokio::task::spawn_blocking(|| probe_listening_ports_in(Path::new("/proc")))
        .await
        .unwrap_or_default()
}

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

fn parse_ufw_tuple_lines(raw: &str, is_v6: bool, next_num: &mut u32, out: &mut Vec<FirewallPortRule>) {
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

fn detect_firewall_backend_sync(firewalld_active: bool) -> FirewallBackendKind {
    let has_ufw = command_in_path("ufw");
    let has_firewalld = command_in_path("firewalld")
        || command_in_path("firewall-cmd")
        || Path::new("/usr/lib/systemd/system/firewalld.service").is_file();

    if has_firewalld && firewalld_active {
        FirewallBackendKind::Firewalld
    } else if has_ufw {
        FirewallBackendKind::Ufw
    } else if has_firewalld && command_in_path("systemctl") {
        FirewallBackendKind::Firewalld
    } else {
        FirewallBackendKind::None
    }
}

/// Read-only probe of the host firewall backend (`UFW`, `firewalld`, or `None`), active state,
/// and configured port rules without ever triggering a Polkit elevation prompt.
pub async fn probe_firewall_rules() -> FirewallRulesSnapshot {
    let (ufw_svc, firewalld_svc) = tokio::join!(
        systemctl_is_active("ufw.service", false),
        systemctl_is_active("firewalld.service", false),
    );
    let backend = detect_firewall_backend_sync(firewalld_svc);

    match backend {
        FirewallBackendKind::None => FirewallRulesSnapshot {
            backend: FirewallBackendKind::None,
            active: false,
            rules: Vec::new(),
        },
        // Read active firewalld ports & services cleanly; fall back to offline query when daemon is stopped.
        FirewallBackendKind::Firewalld => {
            let mut rules = Vec::new();
            if firewalld_svc && command_in_path("firewall-cmd") {
                if let Ok(Ok(out)) = tokio::time::timeout(
                    SHORT_PROBE_TIMEOUT,
                    Command::new("firewall-cmd")
                        .arg("--list-ports")
                        .env("LC_ALL", "C")
                        .stdin(Stdio::null())
                        .kill_on_drop(true)
                        .output(),
                )
                .await
                    && out.status.success()
                {
                    rules.extend(parse_firewalld_list_ports(&String::from_utf8_lossy(
                        &out.stdout,
                    )));
                }
                if let Ok(Ok(out)) = tokio::time::timeout(
                    SHORT_PROBE_TIMEOUT,
                    Command::new("firewall-cmd")
                        .arg("--list-services")
                        .env("LC_ALL", "C")
                        .stdin(Stdio::null())
                        .kill_on_drop(true)
                        .output(),
                )
                .await
                    && out.status.success()
                {
                    for svc in String::from_utf8_lossy(&out.stdout).split_whitespace() {
                        rules.push(FirewallPortRule {
                            rule_num: None,
                            target: format!("service:{svc}"),
                            action: "ALLOW".into(),
                            from: "default-zone".into(),
                        });
                    }
                }
            } else if !firewalld_svc
                && command_in_path("firewall-offline-cmd")
                && let Ok(Ok(out)) = tokio::time::timeout(
                    SHORT_PROBE_TIMEOUT,
                    Command::new("firewall-offline-cmd")
                        .arg("--list-ports")
                        .env("LC_ALL", "C")
                        .stdin(Stdio::null())
                        .kill_on_drop(true)
                        .output(),
                )
                .await
                && out.status.success()
            {
                rules.extend(parse_firewalld_list_ports(&String::from_utf8_lossy(
                    &out.stdout,
                )));
            }
            FirewallRulesSnapshot {
                backend: FirewallBackendKind::Firewalld,
                active: firewalld_svc,
                rules,
            }
        }
        FirewallBackendKind::Ufw => {
            // SAFETY: `geteuid()` is thread-safe and infallible.
            let is_root = unsafe { libc::geteuid() } == 0;
            if is_root
                && command_in_path("ufw")
                && let Ok(Ok(out)) = tokio::time::timeout(
                    SHORT_PROBE_TIMEOUT,
                    Command::new("ufw")
                        .args(["status", "numbered"])
                        .env("LC_ALL", "C")
                        .stdin(Stdio::null())
                        .kill_on_drop(true)
                        .output(),
                )
                .await
                && out.status.success()
            {
                return parse_ufw_status_numbered(&String::from_utf8_lossy(&out.stdout));
            }

            // Unprivileged path: read world-readable `/etc/ufw/ufw.conf` + `user.rules`/`user6.rules`.
            tokio::task::spawn_blocking(move || {
                let conf_enabled = parse_ufw_conf_enabled(Path::new(UFW_CONF_PATH));
                let active = ufw_svc && conf_enabled.unwrap_or(true);
                let v4_raw = fs::read_to_string(UFW_USER_RULES_V4_PATH).unwrap_or_default();
                let v6_raw = fs::read_to_string(UFW_USER_RULES_V6_PATH).unwrap_or_default();
                parse_ufw_user_rules(&v4_raw, &v6_raw, active)
            })
            .await
            .unwrap_or(FirewallRulesSnapshot {
                backend: FirewallBackendKind::Ufw,
                active: ufw_svc,
                rules: Vec::new(),
            })
        }
    }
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
            Ok(vec![
                "/usr/bin/sh".to_string(),
                "-ec".to_string(),
                "if systemctl is-active --quiet firewalld.service; then firewall-cmd --permanent \"$1\" && firewall-cmd --reload; else firewall-offline-cmd \"$1\"; fi".to_string(),
                "niridesk-firewalld".to_string(),
                flag,
            ])
        }
        FirewallBackendKind::None => Err(SystemOpsError::CommandFailed(
            "neither ufw nor firewalld is installed on this system".into(),
        )),
    }
}

/// Build validated `pkexec` arguments for deleting a numbered UFW firewall rule.
pub fn build_delete_ufw_rule_args(rule_num: u32) -> Result<Vec<String>, SystemOpsError> {
    if rule_num == 0 {
        return Err(SystemOpsError::Validation(
            "UFW rule number must be >= 1".into(),
        ));
    }
    Ok(vec![
        "ufw".to_string(),
        "--force".to_string(),
        "delete".to_string(),
        rule_num.to_string(),
    ])
}

/// Build validated `pkexec` arguments for removing a permanent `firewalld` port, port range, or service rule.
/// Accepts `"<port>/<tcp|udp>"`, `"<start>-<end>/<tcp|udp>"`, or `"service:<name>"`.
pub fn build_delete_firewalld_port_rule_args(target: &str) -> Result<Vec<String>, SystemOpsError> {
    let clean = target.trim();
    if let Some(svc) = clean.strip_prefix("service:") {
        if svc.is_empty()
            || svc.len() > 64
            || svc.starts_with('-')
            || !svc
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        {
            return Err(SystemOpsError::Validation(format!(
                "invalid firewalld service name '{svc}'"
            )));
        }
        return Ok(vec![
            "/usr/bin/sh".to_string(),
            "-ec".to_string(),
            "if systemctl is-active --quiet firewalld.service; then firewall-cmd --permanent --remove-service=\"$1\" && firewall-cmd --reload; else firewall-offline-cmd --remove-service=\"$1\"; fi".to_string(),
            "niridesk-firewalld-rm-svc".to_string(),
            svc.to_string(),
        ]);
    }
    let Some((port_s, proto)) = clean.split_once('/') else {
        return Err(SystemOpsError::Validation(format!(
            "invalid firewalld target '{clean}' (expected '<port>/<tcp|udp>', '<start>-<end>/<tcp|udp>', or 'service:<name>')"
        )));
    };
    let normalized_port = if let Some((lo_s, hi_s)) = port_s.split_once('-') {
        let lo: u16 = lo_s.parse().map_err(|_| {
            SystemOpsError::Validation(format!("invalid firewalld range start '{lo_s}'"))
        })?;
        let hi: u16 = hi_s.parse().map_err(|_| {
            SystemOpsError::Validation(format!("invalid firewalld range end '{hi_s}'"))
        })?;
        if lo == 0 || hi < lo {
            return Err(SystemOpsError::Validation(format!(
                "invalid firewalld port range '{port_s}'"
            )));
        }
        format!("{lo}-{hi}")
    } else {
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
    Ok(vec![
        "/usr/bin/sh".to_string(),
        "-ec".to_string(),
        "if systemctl is-active --quiet firewalld.service; then firewall-cmd --permanent \"$1\" && firewall-cmd --reload; else firewall-offline-cmd \"$1\"; fi".to_string(),
        "niridesk-firewalld-rm".to_string(),
        flag,
    ])
}

/// Remove a permanent `firewalld` port or service rule (`pkexec firewall-cmd --permanent ... && --reload`).
pub async fn delete_firewalld_port_rule_via_polkit(target: &str) -> Result<(), SystemOpsError> {
    let args = build_delete_firewalld_port_rule_args(target)?;
    if !command_in_path("firewall-cmd") {
        return Err(SystemOpsError::CommandFailed(
            "firewall-cmd is not installed on this system".into(),
        ));
    }
    run_pkexec_strict(&args, POLKIT_SHORT_TIMEOUT, "firewalld remove rule").await?;
    Ok(())
}

/// Apply or deny a host firewall port rule (`port >= 1`, `proto` in `["tcp", "udp"]`) via Polkit,
/// supporting both `ufw` and `firewalld` dynamically.
pub async fn apply_firewall_port_rule_via_polkit(
    port: u16,
    proto: &str,
    allow: bool,
) -> Result<(), SystemOpsError> {
    let firewalld_svc = systemctl_is_active("firewalld.service", false).await;
    let backend = detect_firewall_backend_sync(firewalld_svc);
    let args = build_apply_firewall_port_rule_args(backend, port, proto, allow)?;
    run_pkexec_strict(&args, POLKIT_SHORT_TIMEOUT, "firewall port rule update").await?;
    Ok(())
}

/// Delete a numbered UFW firewall rule (`pkexec ufw --force delete <rule_num>`).
pub async fn delete_ufw_rule_via_polkit(rule_num: u32) -> Result<(), SystemOpsError> {
    let args = build_delete_ufw_rule_args(rule_num)?;
    if !command_in_path("ufw") {
        return Err(SystemOpsError::CommandFailed(
            "ufw is not installed on this system".into(),
        ));
    }
    run_pkexec_strict(&args, POLKIT_SHORT_TIMEOUT, "ufw delete rule").await?;
    Ok(())
}
