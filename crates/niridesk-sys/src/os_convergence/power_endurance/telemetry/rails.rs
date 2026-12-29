//! Discover actual hwmon power channels without adding overlapping
//! measurements. Pin the source before consulting the shared runtime-PM
//! guard. Skip USB/HID telemetry and dormant or unverified GPU sources.

use super::{numbered, text};
use crate::{
    hardware::gpu_power::hwmon_allowed, os_convergence::firmware_usb_trust::sanitize_single_line,
};
use std::{
    collections::BTreeSet,
    fs::{self, OpenOptions},
    os::{fd::AsRawFd, unix::fs::OpenOptionsExt},
    path::{Path, PathBuf},
};

pub struct Rail {
    pub label: String,
    pub watts: f64,
}

fn channels(dir: &Path) -> BTreeSet<u32> {
    let mut indexes = BTreeSet::new();
    let Ok(items) = fs::read_dir(dir) else {
        return indexes;
    };
    for item in items.take(1024).flatten() {
        let name = item.file_name();
        let Some((prefix, suffix)) = name.to_str().and_then(|s| s.split_once('_')) else {
            continue;
        };
        if matches!(suffix, "average" | "input")
            && numbered(prefix, "power")
            && let Some(n) = prefix.strip_prefix("power").and_then(|s| s.parse().ok())
        {
            indexes.insert(n);
        }
    }
    indexes
}

fn read(entry: fs::DirEntry, live: bool, out: &mut Vec<Rail>) -> Option<()> {
    let name = entry.file_name();
    if !numbered(name.to_str()?, "hwmon") {
        return None;
    }
    let path = entry.path().canonicalize().ok()?;
    if live && (!path.starts_with("/sys/devices") || path.file_name()? != name) {
        return None;
    }
    if path.ancestors().take(32).any(|p| {
        fs::read_link(p.join("subsystem")).ok().is_some_and(|s| {
            matches!(
                s.file_name().and_then(|v| v.to_str()),
                Some("hid" | "bluetooth" | "input" | "usb" | "usb-serial")
            )
        })
    }) {
        return None;
    }
    let source = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let dir = PathBuf::from(format!("/proc/self/fd/{}", source.as_raw_fd()));
    let chip = sanitize_single_line(&text(&dir.join("name")).ok()?, 64);
    if chip.is_empty() || !hwmon_allowed(&dir, &chip) {
        return None;
    }
    for index in channels(&dir) {
        if out.len() >= 64 {
            break;
        }
        let field = |key| dir.join(format!("power{index}_{key}"));
        let read = |key| {
            if !hwmon_allowed(&dir, &chip) {
                return None;
            }
            text(&field(key)).ok()?.parse::<u64>().ok()
        };
        let Some(microwatts) = read("average").or_else(|| read("input")) else {
            continue;
        };
        let channel = text(&field("label"))
            .ok()
            .map(|s| sanitize_single_line(&s, 64))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("power{index}"));
        out.push(Rail {
            label: format!("{} · {chip} · {channel}", name.to_str()?),
            watts: microwatts as f64 / 1e6,
        });
    }
    Some(())
}

pub(super) fn sample(root: &Path) -> Vec<Rail> {
    let mut result = Vec::new();
    if let Ok(items) = fs::read_dir(root) {
        for item in items.take(256).flatten() {
            if result.len() >= 64 {
                break;
            }
            let _ = read(item, root == Path::new("/sys/class/hwmon"), &mut result);
        }
    }
    result.sort_by(|a, b| a.label.cmp(&b.label));
    result
}
