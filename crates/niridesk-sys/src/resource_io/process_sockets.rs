//! Per-process I/O counters, `/proc/net/*` socket table decoders, and FD symlink categorization.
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

/// Parse `/proc/<pid>/io` key-value lines cleanly.
pub fn parse_proc_pid_io(raw: &str) -> ProcessIoCounters {
    let mut out = ProcessIoCounters::default();
    for line in raw.lines() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let Ok(val) = v.trim().parse::<u64>() else {
            continue;
        };
        match k.trim() {
            "rchar" => out.rchar = val,
            "wchar" => out.wchar = val,
            "syscr" => out.syscr = val,
            "syscw" => out.syscw = val,
            "read_bytes" => out.read_bytes = val,
            "write_bytes" => out.write_bytes = val,
            "cancelled_write_bytes" => out.cancelled_write_bytes = val,
            _ => {}
        }
    }
    out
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

/// Parse one `/proc/net/{tcp,tcp6,udp,udp6}` table into socket entries keyed by `inode`.
pub fn parse_proc_net_sockets_into(
    raw: &str,
    protocol: SocketProtocol,
    out: &mut HashMap<u64, ProcNetSocketEntry>,
) {
    let is_v6 = matches!(protocol, SocketProtocol::Tcp6 | SocketProtocol::Udp6);
    for line in raw.lines().take(MAX_PROC_NET_SOCKET_ROWS) {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("sl ") || !trimmed.contains(':') {
            continue;
        }
        let cols: Vec<&str> = trimmed.split_whitespace().take(10).collect();
        if cols.len() < 10 {
            continue;
        }
        let Ok(inode) = cols[9].parse::<u64>() else {
            continue;
        };
        if inode == 0 {
            continue;
        }
        let Some(local_endpoint) = decode_proc_net_endpoint(cols[1], is_v6) else {
            continue;
        };
        let Some(remote_endpoint) = decode_proc_net_endpoint(cols[2], is_v6) else {
            continue;
        };
        let uid = cols[7].parse::<u32>().unwrap_or(0);
        let state = decode_socket_state(cols[3], protocol);

        out.entry(inode).or_insert(ProcNetSocketEntry {
            protocol,
            local_endpoint,
            remote_endpoint,
            state,
            uid,
            inode,
        });
    }
}

/// Byte ceiling per `/proc/net/{tcp,tcp6,udp,udp6}` table (accommodates thousands of sockets).
const MAX_PROC_NET_TABLE_BYTES: usize = 1024 * 1024;

/// Load combined TCP/TCP6/UDP/UDP6 socket inode table from `<proc_root>/net/*`.
pub fn load_proc_net_socket_table_in(proc_root: &Path) -> HashMap<u64, ProcNetSocketEntry> {
    let mut table = HashMap::new();
    let net_dir = proc_root.join("net");
    for (file, proto) in [
        ("tcp", SocketProtocol::Tcp),
        ("tcp6", SocketProtocol::Tcp6),
        ("udp", SocketProtocol::Udp),
        ("udp6", SocketProtocol::Udp6),
    ] {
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
