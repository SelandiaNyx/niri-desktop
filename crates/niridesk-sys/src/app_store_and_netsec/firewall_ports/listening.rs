//! Pure-Rust `/proc/net/*` listening socket inspector & `ss -H -tulpn` output parser.
//!
//! - **What this file owns**: `ListeningPortInfo`, public/loopback bind classification (including
//!   IPv4-mapped IPv6 `::ffff:127.0.0.1`), Bidi/control-char process-name sanitization,
//!   `parse_ss_tulpn_output`, `probe_listening_ports_in`, and async `probe_listening_ports`.
//! - **Explicitly does NOT touch**: Firewall rules (`rules_parse`), Polkit (`probe_and_polkit`),
//!   or external subprocesses (zero `ss` spawns during live probing).
//! - **Safety bounds**: Caps PID scans (`MAX_PORT_PROC_PIDS`) and FD scans (`MAX_PORT_FDS_PER_PID`)
//!   to bound latency and memory on busy hosts.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::net::IpAddr;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::resource_io::{SocketProtocol, SocketState, load_proc_net_socket_table_in};

const MAX_PORT_PROC_PIDS: usize = 2048;
const MAX_PORT_FDS_PER_PID: usize = 256;
const MAX_PROC_COMM_BYTES: usize = 4 * 1024;

/// Active listening TCP/UDP socket parsed from `/proc/net/*` or `ss -H -tulpn`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListeningPortInfo {
    pub proto: String,
    pub local_addr: String,
    pub port: u16,
    pub process_name: String,
    pub pid: Option<u32>,
    pub is_public_bind: bool,
}

/// Strip Unicode Bidi/invisible format and control characters from process names (collapsing
/// whitespace BEFORE `is_control()` so `\t`/`\n`/`\r` never glue tokens) so untrusted
/// `/proc/<pid>/comm` or `ss` output cannot spoof UI columns or logs.
pub(super) fn sanitize_proc_name(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_ws = true;
    for ch in raw.chars() {
        if matches!(
            ch,
            '\u{061C}'
                | '\u{200B}'..='\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2060}'
                | '\u{2066}'..='\u{2069}'
                | '\u{FEFF}'
        ) {
            continue;
        }
        // Check whitespace BEFORE `is_control()` because `\t`/`\n`/`\r`/`\x0B`/`\x0C` match both.
        if ch.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
            continue;
        }
        if ch.is_control() {
            continue;
        }
        out.push(ch);
        prev_ws = false;
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

pub(super) fn is_public_bind_addr(raw_addr: &str) -> bool {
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
            sanitize_proc_name(&after_q[..q_end])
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
                    crate::fs_safe::read_string_bounded_strict(
                        &entry.path().join("comm"),
                        MAX_PROC_COMM_BYTES,
                        false,
                    )
                    .map(|s| sanitize_proc_name(s.trim()))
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
