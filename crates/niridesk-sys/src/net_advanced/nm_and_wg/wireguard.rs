//! Kernel WireGuard status only. The generic WireGuard device API can
//! return private and preshared keys even when a formatter suppresses them.
//! Only netdev attributes are read here, never the device configuration,
//! peer addresses or keys. An interface being up is not a handshake.

use super::super::{WG_PROBE_TIMEOUT, is_valid_wg_iface};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::io::{self, ErrorKind};
use std::path::Path;

#[cfg(test)]
mod tests;

const MAX_INTERFACES: usize = 1024;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireGuardInterfaceInfo {
    pub interface: String,
    pub operstate: String,
    /// Optional whole-interface counters. These do not identify any peer.
    pub traffic: Option<(u64, u64)>,
}

fn read(dir: &Path, key: &str) -> io::Result<String> {
    // /sys/class/net entries are kernel symlinks, the attributes below
    // them are regular files. Do not follow a substituted attribute.
    crate::fs_safe::read_string_bounded_strict(
        &dir.join(key),
        if key == "uevent" { 16 * 1024 } else { 4096 },
        true,
    )
}

fn state(dir: &Path) -> &'static str {
    let oper = read(dir, "operstate").unwrap_or_default();
    match oper.trim() {
        "down" => "down",
        "up" => "up",
        // Virtual interfaces commonly report UNKNOWN even while enabled.
        // IFF_UP describes administration. It says nothing about peers.
        "unknown" => {
            let flags = read(dir, "flags").unwrap_or_default();
            match flags
                .trim()
                .strip_prefix("0x")
                .and_then(|v| u32::from_str_radix(v, 16).ok())
            {
                Some(v) if v & 1 != 0 => "up",
                Some(_) => "down",
                None => "unknown",
            }
        }
        _ => "unknown",
    }
}

fn counters(dir: &Path) -> Option<(u64, u64)> {
    let number = |attr| read(dir, attr).ok()?.trim().parse::<u64>().ok();
    Some((
        number("statistics/rx_bytes")?,
        number("statistics/tx_bytes")?,
    ))
}

fn invalid() -> io::Error {
    io::Error::new(
        ErrorKind::InvalidData,
        "network interface changed or incomplete",
    )
}

fn field<'a>(raw: &'a str, prefix: &str) -> io::Result<Option<&'a str>> {
    let mut fields = raw.lines().filter_map(|line| line.strip_prefix(prefix));
    let first = fields.next();
    if fields.next().is_some() {
        return Err(invalid());
    }
    Ok(first)
}

fn inspect(dir: &Path) -> io::Result<Option<(u32, WireGuardInterfaceInfo)>> {
    let raw = read(dir, "uevent")?;
    let name = dir
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(invalid)?;
    let identity = field(&raw, "INTERFACE=")?.ok_or_else(invalid)?;
    if name != identity {
        return Err(invalid());
    }
    let Some(kind) = field(&raw, "DEVTYPE=")? else {
        return Ok(None);
    };
    if !kind.eq_ignore_ascii_case("wireguard") {
        return Ok(None);
    }
    if !is_valid_wg_iface(name) || name == "lo" || name.contains(':') {
        return Err(invalid());
    }
    let index = field(&raw, "IFINDEX=")?
        .and_then(|s| s.parse::<u32>().ok())
        .filter(|id| *id > 0)
        .ok_or_else(invalid)?;
    let result = WireGuardInterfaceInfo {
        interface: name.into(),
        operstate: state(dir).into(),
        traffic: counters(dir),
    };
    // An interface can be moved to a namespace, renamed or recreated
    // between reads. Never combine two different devices into one row.
    if read(dir, "uevent")? != raw {
        return Err(invalid());
    }
    Ok(Some((index, result)))
}

/// Missing or unreadable attributes are not evidence that no tunnel exists.
pub fn probe_wireguard_sysfs_in(root: &Path) -> io::Result<Vec<WireGuardInterfaceInfo>> {
    let mut list = Vec::new();
    let mut seen = BTreeSet::new();
    for (n, entry) in std::fs::read_dir(root)?.enumerate() {
        if n >= MAX_INTERFACES {
            return Err(invalid());
        }
        let entry = entry?;
        if entry.file_name() == "lo" {
            continue;
        }
        if let Some((index, interface)) = inspect(&entry.path())? {
            if !seen.insert(index) {
                return Err(invalid());
            }
            list.push(interface);
        }
    }
    list.sort_unstable_by(|a, b| a.interface.cmp(&b.interface));
    Ok(list)
}

pub async fn probe_wireguard_interfaces() -> io::Result<Vec<WireGuardInterfaceInfo>> {
    tokio::time::timeout(
        WG_PROBE_TIMEOUT,
        tokio::task::spawn_blocking(|| probe_wireguard_sysfs_in(Path::new("/sys/class/net"))),
    )
    .await
    .map_err(|_| io::Error::from(ErrorKind::TimedOut))?
    .map_err(|_| io::Error::other("interface observer unavailable"))?
}
