//! Passive, explicit ACPI wakeup inspection. /proc/acpi/wakeup is a toggle
//! keyed by at most four bytes. It cannot express a desired final state.
//! Never replay it via tmpfiles or expose it as an idempotent switch. USB
//! wake policy is separately governed by hardware_control::usb_autosuspend.

use crate::hardware_control::usb_autosuspend::{Legacy, acpi_legacy};
use rustix::fs::{CWD, Mode, OFlags, PROC_SUPER_MAGIC, ResolveFlags, fstatfs, openat2};
use std::{
    fs::File,
    io::{self, ErrorKind, Read},
    os::unix::fs::MetadataExt,
};

const MAX_BYTES: u64 = 128 * 1024;
const MAX_ROWS: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpiWakeupEntry {
    pub device: String,
    pub s_state: String,
    pub enabled: Option<bool>,
    pub sysfs_node: String,
}

pub struct AcpiWakeupReport {
    pub available: bool,
    pub entries: Vec<AcpiWakeupEntry>,
    pub partial: bool,
    pub legacy: Legacy,
}

fn table() -> io::Result<String> {
    let root = openat2(
        CWD,
        "/proc",
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )?;
    if fstatfs(&root)?.f_type != PROC_SUPER_MAGIC {
        return Err(ErrorKind::PermissionDenied.into());
    }
    let file = File::from(openat2(
        &root,
        "acpi/wakeup",
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_XDEV | ResolveFlags::NO_SYMLINKS,
    )?);
    let meta = file.metadata()?;
    if !meta.is_file() || meta.uid() != 0 || meta.mode() & 0o022 != 0 {
        return Err(ErrorKind::PermissionDenied.into());
    }
    let mut data = String::new();
    file.take(MAX_BYTES + 1).read_to_string(&mut data)?;
    if data.len() as u64 > MAX_BYTES {
        return Err(ErrorKind::FileTooLarge.into());
    }
    Ok(data)
}

fn valid(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 96
        && !text.contains("..")
        && text
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._:-".contains(&c))
}

/// Parse kernel output without reading a driver link supplied by a row.
/// A physical node's state can reflect both itself and its ACPI parent.
/// The kernel can print several nodes, omitting columns on continuations.
pub fn parse_proc_acpi_wakeup(raw: &str) -> (Vec<AcpiWakeupEntry>, bool) {
    let mut entries = Vec::new();
    let mut prior = None;
    let mut partial = false;
    for line in raw.lines() {
        if line.trim().is_empty() || line.starts_with("Device\t") || line.starts_with("Device ") {
            prior = None;
            continue;
        }
        if entries.len() == MAX_ROWS {
            partial = true;
            break;
        }
        let mut words = line.split_ascii_whitespace();
        let row = if line.starts_with("\t\t") {
            prior
        } else {
            words.next().zip(words.next()).filter(|(name, state)| {
                valid(name) && matches!(state.as_bytes(), [b'S', b'0'..=b'5'])
            })
        };
        prior = row;
        let Some(((device, state), flag)) = row.zip(words.next()) else {
            prior = None;
            partial = true;
            continue;
        };
        let enabled = match flag {
            "enabled" | "*enabled" => Some(true),
            "disabled" | "*disabled" => Some(false),
            _ => {
                partial = true;
                None
            }
        };
        let node = match words.next() {
            Some(s) if valid(s) && words.next().is_none() => s,
            None => "",
            _ => {
                partial = true;
                ""
            }
        };
        entries.push(AcpiWakeupEntry {
            device: device.into(),
            s_state: state.into(),
            enabled,
            sysfs_node: node.into(),
        });
    }
    (entries, partial)
}

/// Called only from the explicit ACPI section. A missing or inaccessible
/// table is not proof that the platform has zero wake sources.
pub fn inspect_acpi_wakeup() -> AcpiWakeupReport {
    let data = table();
    let available = data.is_ok();
    let (entries, partial) = data
        .map(|raw| parse_proc_acpi_wakeup(&raw))
        .unwrap_or_default();
    AcpiWakeupReport {
        entries,
        partial,
        available,
        legacy: acpi_legacy(),
    }
}

#[cfg(test)]
mod tests;
