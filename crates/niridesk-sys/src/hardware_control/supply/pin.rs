//! Resolve the class link once. The pinned directory remains the parent
//! for every attribute lookup even if the power supply is replaced.
//! The type is provided by power_supply core. Exclude HID parents and
//! device-scoped objects before status, capacity, voltage or current reads,
//! which can send requests to sleeping wireless devices via hid-input.

use super::{Aggregate, BatteryMetric, ChargeState, RawBatterySample, aggregate_samples};
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

pub const MAX_SYSFS_ATTR_BYTES: usize = 256;
pub const MAX_POWER_SUPPLY_ENTRIES: usize = 128;
pub const MAX_BATTERIES: usize = 16;

pub(crate) struct Supply {
    pub(crate) name: String,
    fd: File,
}

impl Supply {
    pub(crate) fn path(&self) -> PathBuf {
        format!("/proc/self/fd/{}", self.fd.as_raw_fd()).into()
    }

    // Sysfs commonly reports PAGE_SIZE even for a two-byte number. Cap
    // the actual stream and reject links; st_size is not its text length.
    fn attr(&self, name: &str) -> io::Result<String> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
            .open(self.path().join(name))?;
        if !file.metadata()?.is_file() {
            return Err(ErrorKind::InvalidData.into());
        }
        let mut bytes = Vec::new();
        file.take((MAX_SYSFS_ATTR_BYTES + 1) as u64)
            .read_to_end(&mut bytes)?;
        if bytes.len() > MAX_SYSFS_ATTR_BYTES {
            return Err(ErrorKind::InvalidData.into());
        }
        let text = std::str::from_utf8(&bytes).map_err(|_| ErrorKind::InvalidData)?;
        Ok(text.trim().to_owned())
    }

    // Expose only read-only sample attributes, not caller-defined
    // relative paths or a way to open an arbitrary sysfs node.
    pub(crate) fn reading(&self, leaf: &'static str) -> Option<String> {
        match leaf {
            "status" | "capacity" | "energy_now" | "energy_full" | "energy_full_design"
            | "charge_now" | "charge_full" | "charge_full_design" | "power_now" | "voltage_now"
            | "current_now" | "cycle_count" => self.attr(leaf).ok(),
            _ => None,
        }
    }

    fn acceptable(&self, name: &str, test: impl FnOnce(&str) -> bool) -> bool {
        match self.attr(name) {
            // Some ACPI drivers do not export scope or present. A missing
            // optional file differs from a denial, corruption or unplug.
            Err(e) => e.kind() == ErrorKind::NotFound,
            Ok(value) => test(&value),
        }
    }

    fn pin(entry: fs::DirEntry, live: bool, battery: bool, strict: bool) -> Option<Self> {
        let name = entry.file_name().into_string().ok()?;
        let dir = entry.path().canonicalize().ok()?;
        if live
            && (!dir.starts_with("/sys/devices")
                || dir.file_name()? != entry.file_name()
                || dir.parent()?.file_name()? != "power_supply")
        {
            return None;
        }
        // Some HID drivers omit scope. Look at bus links, not model
        // prefixes or hard-coded USB adapter IDs.
        let mut host = false;
        for ancestor in dir.ancestors().take(32) {
            if live && ancestor == Path::new("/sys/devices") {
                break;
            }
            let bus = match fs::read_link(ancestor.join("subsystem")) {
                Ok(name) => name,
                Err(e) if !strict || e.kind() == ErrorKind::NotFound => continue,
                Err(_) => return None,
            };
            match bus.file_name()?.to_str()? {
                "hid" | "bluetooth" | "input" => return None,
                "usb" | "usb-serial" if battery => return None,
                "acpi" | "platform" | "i2c" | "spi" | "smbus" => host = true,
                _ => (),
            }
        }
        let fd = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(dir)
            .ok()?;
        let supply = Self { name, fd };
        let kind = supply.attr("type").ok()?;
        let matches = if battery {
            kind.eq_ignore_ascii_case("battery")
        } else {
            matches!(
                kind.to_ascii_lowercase().as_str(),
                "mains" | "usb" | "usb_c" | "usb_pd" | "usb_pd_drp" | "wireless"
            )
        };
        if !matches
            || !match supply.attr("scope") {
                Ok(scope) => scope.eq_ignore_ascii_case("system"),
                Err(e) => e.kind() == ErrorKind::NotFound && (!strict || host),
            }
            || !supply.acceptable("present", |v| {
                v.parse::<u64>().ok() == Some(1) || v.eq_ignore_ascii_case("true")
            })
        {
            return None;
        }
        let before = supply.fd.metadata().ok()?;
        let now = entry.path().metadata().ok()?;
        (before.dev() == now.dev() && before.ino() == now.ino()).then_some(supply)
    }

    fn pair(&self, now: &str, full: &str) -> Option<(u64, u64)> {
        let now = self.attr(now).ok()?.parse().ok()?;
        let full = self.attr(full).ok()?.parse().ok()?;
        (full > 0).then_some((now, full))
    }

    fn sample(&self) -> Option<RawBatterySample> {
        let metric = if let Some((now, full)) = self.pair("energy_now", "energy_full") {
            BatteryMetric::EnergyUwh { now, full }
        } else if let Some((now, full)) = self.pair("charge_now", "charge_full") {
            BatteryMetric::ChargeUah { now, full }
        } else {
            let percent = self.attr("capacity").ok()?.parse::<i64>().ok()?;
            BatteryMetric::CapacityOnly(percent.clamp(0, 100) as u8)
        };
        let state = ChargeState::from_sysfs(&self.attr("status").unwrap_or_default());
        Some(RawBatterySample { metric, state })
    }
}

fn enumerate(root: &Path, battery: bool) -> impl Iterator<Item = Supply> {
    let live = root == Path::new(super::super::power_probe::POWER_SUPPLY_ROOT);
    let mut seen = std::collections::BTreeSet::new();
    fs::read_dir(root)
        .into_iter()
        .flatten()
        .take(MAX_POWER_SUPPLY_ENTRIES)
        .flatten()
        .filter_map(move |e| {
            let supply = Supply::pin(e, live, battery, false)?;
            let m = supply.fd.metadata().ok()?;
            seen.insert((m.dev(), m.ino())).then_some(supply)
        })
}

pub fn probe(root: &Path) -> Option<Aggregate> {
    let samples = enumerate(root, true)
        .filter_map(|s| s.sample())
        .take(MAX_BATTERIES)
        .collect::<Vec<_>>();
    aggregate_samples(&samples)
}

/// Detailed endurance readings require positive system evidence when
/// scope is absent. Never promote the first BAT* name to a primary source.
pub(crate) fn batteries(root: &Path) -> (Vec<Supply>, bool) {
    let live = root == Path::new(super::super::power_probe::POWER_SUPPLY_ROOT);
    let mut result = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut partial = false;
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(e) => return (result, e.kind() != ErrorKind::NotFound),
    };
    for (index, item) in entries.enumerate() {
        if index == MAX_POWER_SUPPLY_ENTRIES {
            partial = true;
            break;
        }
        let Ok(item) = item else {
            partial = true;
            continue;
        };
        let Some(supply) = Supply::pin(item, live, true, true) else {
            continue;
        };
        let Ok(stamp) = supply.fd.metadata() else {
            partial = true;
            continue;
        };
        if seen.insert((stamp.dev(), stamp.ino())) {
            if result.len() == MAX_BATTERIES {
                partial = true;
                break;
            }
            result.push(supply);
        }
    }
    result.sort_by(|a, b| a.name.cmp(&b.name));
    (result, partial)
}

pub(crate) fn external_online(root: &Path) -> Option<bool> {
    let mut result = None;
    for supply in enumerate(root, false) {
        match supply.attr("online").as_deref() {
            Ok("1" | "2") => return Some(true),
            Ok("0") => result = Some(false),
            _ => {}
        }
    }
    result
}
