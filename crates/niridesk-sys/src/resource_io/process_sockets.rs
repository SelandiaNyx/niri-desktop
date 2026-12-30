//! Per-process I/O counters, socket table decoders and FD types. A process
//! query reads only the target's network namespace and keeps only requested
//! socket inodes. The system listener API continues to use /proc/net.
//!
//! - **What this file owns**: `ProcessIoCounters`, `ProcessIoAccess`, `SocketProtocol`,
//!   `SocketState`, `ProcNetSocketEntry`, `FdCategory`, `OpenFdEntry`, `OpenFdBreakdown`,
//!   `ProcessFdAccess`, `ProcessResourceInspection`, `parse_proc_pid_io`,
//!   `decode_proc_net_endpoint`, `parse_proc_net_sockets_into`, `load_proc_net_socket_table_in`,
//!   and `categorize_fd_target`.
//! - **Explicitly does NOT own**: `/proc/<pid>/fd` directory traversal (`process_inspect.rs`).

use std::collections::HashMap;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::path::Path;

use serde::{Deserialize, Serialize};

/// Cumulative byte and syscall I/O counters parsed from `/proc/<pid>/io`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessIoCounters {
    pub rchar: u64,
    pub wchar: u64,
    pub syscr: u64,
    pub syscw: u64,
    pub read_bytes: u64,
    pub write_bytes: u64,
    pub cancelled_write_bytes: u64,
}

/// Access outcome for `/proc/<pid>/io` (root-owned processes degrade cleanly to `PermissionDenied`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProcessIoAccess {
    Available(ProcessIoCounters),
    PermissionDenied,
    NotFound,
}

/// Kernel socket table protocol parsed from `/proc/net/{tcp,tcp6,udp,udp6}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SocketProtocol {
    Tcp,
    Tcp6,
    Udp,
    Udp6,
}

impl SocketProtocol {
    pub const fn as_badge(self) -> &'static str {
        match self {
            Self::Tcp => "TCP",
            Self::Tcp6 => "TCP6",
            Self::Udp => "UDP",
            Self::Udp6 => "UDP6",
        }
    }
}

/// Kernel TCP/UDP socket state decoded from `/proc/net/{tcp,tcp6,udp,udp6}` hex state code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SocketState {
    Listen,
    Established,
    SynSent,
    SynRecv,
    FinWait1,
    FinWait2,
    TimeWait,
    Close,
    CloseWait,
    LastAck,
    Closing,
    Bound,
    Unknown(u8),
}

impl SocketState {
    pub fn rank(self) -> u8 {
        match self {
            Self::Listen => 0,
            Self::Bound => 1,
            Self::Established => 2,
            Self::SynSent | Self::SynRecv => 3,
            _ => 4,
        }
    }
}

/// Resolved TCP/UDP socket entry matched by `inode` from `/proc/net/*`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcNetSocketEntry {
    pub protocol: SocketProtocol,
    pub local_endpoint: String,
    pub remote_endpoint: String,
    pub state: SocketState,
    pub uid: u32,
    pub inode: u64,
}

/// Open file descriptor classification for `/proc/<pid>/fd/*` symlink targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FdCategory {
    RegularFile,
    Pipe,
    Socket,
    AnonInode,
    Device,
    Other,
}

/// Single categorized open FD entry from `/proc/<pid>/fd/<n>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenFdEntry {
    pub fd: i32,
    pub category: FdCategory,
    pub target: String,
    pub socket_inode: Option<u64>,
    pub socket: Option<ProcNetSocketEntry>,
}

/// Bounded summary and categorized breakdown of `/proc/<pid>/fd` (max 256 entries).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenFdBreakdown {
    pub scanned_total: usize,
    /// The descriptor list is incomplete (cap, denied link or concurrent change).
    pub truncated: bool,
    pub regular_files: usize,
    pub pipes: usize,
    pub sockets: usize,
    pub anon_inodes: usize,
    pub epoll_count: usize,
    pub eventfd_count: usize,
    pub devices: usize,
    pub other: usize,
    pub device_paths: Vec<String>,
    pub notable_files: Vec<String>,
    pub resolved_sockets: Vec<ProcNetSocketEntry>,
    pub entries: Vec<OpenFdEntry>,
}

/// Access outcome for `/proc/<pid>/fd` (root-owned processes degrade cleanly to `PermissionDenied`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProcessFdAccess {
    Available(OpenFdBreakdown),
    PermissionDenied,
    NotFound,
}

/// Combined per-process I/O counters, FD breakdown, and resolved TCP/UDP sockets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessResourceInspection {
    pub pid: i32,
    pub io: ProcessIoAccess,
    pub fds: ProcessFdAccess,
}

/// The compatibility parser exposes any recognized counters. A live panel
/// needs all seven kernel fields, including real zeros, exactly once.
pub fn parse_proc_pid_io(raw: &str) -> ProcessIoCounters {
    io_fields(raw).0
}

pub(super) fn complete_io(raw: &str) -> Option<ProcessIoCounters> {
    let (values, complete) = io_fields(raw);
    complete.then_some(values)
}

fn io_fields(raw: &str) -> (ProcessIoCounters, bool) {
    let mut out = ProcessIoCounters::default();
    let mut seen = 0_u8;
    let mut valid = true;
    for line in raw.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let (bit, counter) = match key.trim() {
            "rchar" => (1, &mut out.rchar),
            "wchar" => (2, &mut out.wchar),
            "syscr" => (4, &mut out.syscr),
            "syscw" => (8, &mut out.syscw),
            "read_bytes" => (16, &mut out.read_bytes),
            "write_bytes" => (32, &mut out.write_bytes),
            "cancelled_write_bytes" => (64, &mut out.cancelled_write_bytes),
            _ => continue,
        };
        let value = value.trim();
        valid &= seen & bit == 0 && value.bytes().all(|b| b.is_ascii_digit());
        seen |= bit;
        if let Ok(number) = value.parse() {
            *counter = number;
        } else {
            valid = false;
        }
    }
    (out, valid && seen == 0x7f)
}

fn is_ascii_hex_str(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Decode a Linux `/proc/net/{tcp,tcp6,udp,udp6}` socket hex `ADDR:PORT` token.
pub fn decode_proc_net_endpoint(raw: &str, is_v6: bool) -> Option<String> {
    let (addr_hex, port_hex) = raw.trim().split_once(':')?;
    if port_hex.len() > 4 || !is_ascii_hex_str(port_hex) || !is_ascii_hex_str(addr_hex) {
        return None;
    }
    let port = u16::from_str_radix(port_hex, 16).ok()?;
    if is_v6 {
        if addr_hex.len() != 32 {
            return None;
        }
        let mut bytes = [0_u8; 16];
        let (chunks, _) = bytes.as_chunks_mut::<4>();
        for (i, chunk) in chunks.iter_mut().enumerate() {
            let word = u32::from_str_radix(&addr_hex[i * 8..(i + 1) * 8], 16).ok()?;
            chunk.copy_from_slice(&word.to_ne_bytes());
        }
        let ip = Ipv6Addr::from(bytes);
        Some(format!("[{ip}]:{port}"))
    } else {
        if addr_hex.len() != 8 {
            return None;
        }
        let word = u32::from_str_radix(addr_hex, 16).ok()?;
        let ip = Ipv4Addr::from(word.to_ne_bytes());
        Some(format!("{ip}:{port}"))
    }
}

fn decode_socket_state(hex_code: &str, proto: SocketProtocol) -> SocketState {
    let trimmed = hex_code.trim();
    let code = if trimmed.len() <= 2 && is_ascii_hex_str(trimmed) {
        u8::from_str_radix(trimmed, 16).unwrap_or(0)
    } else {
        0
    };
    match code {
        0x01 => SocketState::Established,
        0x02 => SocketState::SynSent,
        0x03 => SocketState::SynRecv,
        0x04 => SocketState::FinWait1,
        0x05 => SocketState::FinWait2,
        0x06 => SocketState::TimeWait,
        0x07 => {
            if matches!(proto, SocketProtocol::Udp | SocketProtocol::Udp6) {
                SocketState::Bound
            } else {
                SocketState::Close
            }
        }
        0x08 => SocketState::CloseWait,
        0x09 => SocketState::LastAck,
        0x0A => SocketState::Listen,
        0x0B => SocketState::Closing,
        other => SocketState::Unknown(other),
    }
}

/// Hard row cap when parsing a single `/proc/net/*` table directly or from disk.
const MAX_PROC_NET_SOCKET_ROWS: usize = 16_384;

/// Only the first ten columns are common to TCP and UDP. Delay endpoint
/// decoding until the inode is known to belong to an inspected descriptor.
struct SocketRow<'a> {
    slot: &'a str,
    local: &'a str,
    remote: &'a str,
    status: &'a str,
    uid: &'a str,
    inode: &'a str,
}

impl<'a> SocketRow<'a> {
    fn parse(line: &'a str) -> Option<Self> {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("sl ") || !trimmed.contains(':') {
            return None;
        }
        let mut cols = trimmed.split_whitespace();
        Some(Self {
            slot: cols.next()?,
            local: cols.next()?,
            remote: cols.next()?,
            status: cols.next()?,
            uid: cols.nth(3)?,
            inode: cols.nth(1)?,
        })
    }

    fn decode(&self, protocol: SocketProtocol, uid: u32, inode: u64) -> Option<ProcNetSocketEntry> {
        let v6 = matches!(protocol, SocketProtocol::Tcp6 | SocketProtocol::Udp6);
        Some(ProcNetSocketEntry {
            protocol,
            local_endpoint: decode_proc_net_endpoint(self.local, v6)?,
            remote_endpoint: decode_proc_net_endpoint(self.remote, v6)?,
            state: decode_socket_state(self.status, protocol),
            uid,
            inode,
        })
    }
}

const TABLES: [(&str, SocketProtocol); 4] = [
    ("tcp", SocketProtocol::Tcp),
    ("tcp6", SocketProtocol::Tcp6),
    ("udp", SocketProtocol::Udp),
    ("udp6", SocketProtocol::Udp6),
];

/// Parse one /proc/net table for system-level listeners. Preserve the
/// existing first-entry policy and permissive UID fallback in this API.
pub fn parse_proc_net_sockets_into(
    raw: &str,
    protocol: SocketProtocol,
    out: &mut HashMap<u64, ProcNetSocketEntry>,
) {
    for row in raw
        .lines()
        .take(MAX_PROC_NET_SOCKET_ROWS)
        .filter_map(SocketRow::parse)
    {
        let Ok(inode) = row.inode.parse() else {
            continue;
        };
        if inode != 0
            && let Some(socket) = row.decode(protocol, row.uid.parse().unwrap_or(0), inode)
        {
            out.entry(inode).or_insert(socket);
        }
    }
}

/// /proc/net points to the inspector's own namespace. The selected task
/// can be in a different one. Read only its tables, never fall back to
/// the inspector's peers, and keep at most one entry per requested inode.
/// Missing or inaccessible tables leave sockets unresolved.
pub(super) fn task_sockets(
    pid_dir: &Path,
    wanted: &std::collections::HashSet<u64>,
) -> HashMap<u64, ProcNetSocketEntry> {
    let mut sockets = HashMap::new();
    let net = pid_dir.join("net");
    if wanted.is_empty() || !net.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return sockets;
    }
    let mut seen = std::collections::HashSet::new();
    for (file, protocol) in TABLES {
        let Ok(raw) = crate::fs_safe::read_string_bounded_strict(
            &net.join(file),
            MAX_PROC_NET_TABLE_BYTES,
            true,
        ) else {
            continue;
        };
        for row in raw
            .lines()
            .take(MAX_PROC_NET_SOCKET_ROWS)
            .filter_map(SocketRow::parse)
        {
            if !row.inode.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            let Ok(inode) = row.inode.parse::<u64>() else {
                continue;
            };
            if inode == 0 || !wanted.contains(&inode) {
                continue;
            }
            // A duplicate, even in a different protocol table, is
            // ambiguous. Do not guess which peer the FD belongs to.
            if !seen.insert(inode) {
                sockets.remove(&inode);
                continue;
            }
            if row
                .slot
                .strip_suffix(':')
                .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
                && row.uid.bytes().all(|b| b.is_ascii_digit())
                && row.status.len() == 2
                && is_ascii_hex_str(row.status)
                && let Ok(uid) = row.uid.parse::<u32>()
                && let Some(socket) = row.decode(protocol, uid, inode)
            {
                sockets.insert(inode, socket);
            }
        }
    }
    sockets
}

/// Byte ceiling per `/proc/net/{tcp,tcp6,udp,udp6}` table (accommodates thousands of sockets).
const MAX_PROC_NET_TABLE_BYTES: usize = 1024 * 1024;

/// Load combined TCP/TCP6/UDP/UDP6 socket inode table from `<proc_root>/net/*`.
pub fn load_proc_net_socket_table_in(proc_root: &Path) -> HashMap<u64, ProcNetSocketEntry> {
    let mut table = HashMap::new();
    let net_dir = proc_root.join("net");
    for (file, proto) in TABLES {
        if let Ok(raw) = crate::fs_safe::read_string_bounded_strict(
            &net_dir.join(file),
            MAX_PROC_NET_TABLE_BYTES,
            false,
        ) {
            parse_proc_net_sockets_into(&raw, proto, &mut table);
        }
    }
    table
}

/// Classify a `/proc/<pid>/fd/<n>` symlink target string into its FD category and optional socket inode.
pub fn categorize_fd_target(target: &str) -> (FdCategory, Option<u64>) {
    let t = target.trim();
    if let Some(rest) = t.strip_prefix("socket:[")
        && let Some(num) = rest.strip_suffix(']')
        && !num.is_empty()
        && num.bytes().all(|b| b.is_ascii_digit())
        && let Ok(inode) = num.parse::<u64>()
    {
        return (FdCategory::Socket, Some(inode));
    }
    if t.starts_with("socket:[") {
        return (FdCategory::Socket, None);
    }
    if t.starts_with("pipe:[") {
        return (FdCategory::Pipe, None);
    }
    if t.starts_with("anon_inode:") {
        return (FdCategory::AnonInode, None);
    }
    if t.starts_with("/dev/") && !t.starts_with("/dev/shm/") {
        return (FdCategory::Device, None);
    }
    if t.starts_with('/') {
        return (FdCategory::RegularFile, None);
    }
    (FdCategory::Other, None)
}
