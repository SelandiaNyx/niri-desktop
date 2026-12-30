//! Passive Rail temperatures from sysfs thermal and hwmon classes.
//! Filter on static names first. Temperature reads can send SMART commands,
//! resume an idle device or inhibit suspension even when opened read-only.
//! One capture serves the enabled queries of one polling cycle only.

#[cfg(test)]
mod tests;

use super::{DeclarativeProbeKind, DeclarativeStatusCapsule};
use crate::hardware::gpu_power::hwmon_allowed;
use crate::hardware_control::{SensorCategory, classify_hwmon_chip};
use crate::os_convergence::rail_layout::is_valid_thermal_zone_query;
use rustix::fs::{Mode, OFlags, ResolveFlags, open, openat2};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

const DIRECTORY: OFlags = OFlags::PATH.union(OFlags::DIRECTORY).union(OFlags::CLOEXEC);
const BELOW: ResolveFlags = ResolveFlags::BENEATH
    .union(ResolveFlags::NO_XDEV)
    .union(ResolveFlags::NO_MAGICLINKS);

/// Kernel class links legitimately point into /sys/devices. Pin their
/// resolved directory before checking its name. A reused index must never
/// change which device receives the subsequent input read.
fn directory(root: &File, relative: &Path) -> Option<File> {
    openat2(root, relative, DIRECTORY, Mode::empty(), BELOW)
        .ok()
        .map(File::from)
}

fn pinned(dir: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()))
}

fn attribute(dir: &File, leaf: &str) -> Option<String> {
    let file = File::from(
        openat2(
            dir,
            leaf,
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::empty(),
            BELOW | ResolveFlags::NO_SYMLINKS,
        )
        .ok()?,
    );
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    // Sysfs reports a page in st_size even for a two-byte number. Bound
    // the actual stream and reject a long prefix rather than truncating it.
    let mut text = String::new();
    file.take(129).read_to_string(&mut text).ok()?;
    if text.len() > 128 || text.contains('\0') {
        return None;
    }
    Some(text.trim().to_owned())
}

fn eligible(name: &str) -> bool {
    // Package thermal zones can use different names from their hwmon
    // counterparts. Unknown sources remain available on demand in Studio,
    // never through a repeating probe that might wake a peripheral.
    matches!(name, "x86_pkg" | "cpu-thermal")
        || matches!(
            classify_hwmon_chip(name),
            SensorCategory::Cpu | SensorCategory::Motherboard | SensorCategory::Gpu
        )
}

#[derive(Default)]
pub(super) struct Readings {
    peak: BTreeMap<String, Option<(i16, String)>>,
}

impl Readings {
    pub(super) fn capture<'a>(
        root: &Path,
        capsules: impl IntoIterator<Item = &'a DeclarativeStatusCapsule>,
    ) -> Self {
        let mut readings = Self::default();
        for cap in capsules {
            if cap.enabled
                && let DeclarativeProbeKind::SysfsThermal { zone_name, .. } = &cap.probe
                && is_valid_thermal_zone_query(zone_name)
            {
                readings
                    .peak
                    .insert(zone_name.trim().to_ascii_lowercase(), None);
            }
        }
        if readings.peak.is_empty() {
            return readings;
        }
        let Ok(fd) = open(root, DIRECTORY | OFlags::NOFOLLOW, Mode::empty()) else {
            return readings;
        };
        let sys = File::from(fd);
        readings.scan(&sys, "class/thermal", "thermal_zone", "type", "temp");
        readings.scan(&sys, "class/hwmon", "hwmon", "name", "temp1_input");
        readings
    }

    fn scan(&mut self, root: &File, class: &str, prefix: &str, name: &str, input: &str) {
        let Some(class_dir) = directory(root, Path::new(class)) else {
            return;
        };
        let Ok(entries) = fs::read_dir(pinned(&class_dir)) else {
            return;
        };
        for entry in entries.take(128).flatten() {
            let node = entry.file_name();
            if !node
                .to_str()
                .and_then(|n| n.strip_prefix(prefix))
                .is_some_and(|id| !id.is_empty() && id.bytes().all(|c| c.is_ascii_digit()))
            {
                continue;
            }
            if let Some(dir) = directory(root, &Path::new(class).join(node)) {
                self.consider(&dir, name, input);
            }
        }
    }

    fn consider(&mut self, dir: &File, name: &str, input: &str) {
        let Some(label) = attribute(dir, name) else {
            return;
        };
        let lower = label.to_ascii_lowercase();
        if !is_valid_thermal_zone_query(&label)
            || !self.peak.keys().any(|query| lower.contains(query))
            || !eligible(&lower)
            || !hwmon_allowed(&pinned(dir), &lower)
        {
            return;
        }
        let Some(milli) = attribute(dir, input)
            .and_then(|raw| raw.parse::<i32>().ok())
            .filter(|v| (-20_000..=140_000).contains(v))
        else {
            return;
        };
        let degrees = (milli / 1000) as i16;
        for (query, best) in &mut self.peak {
            if lower.contains(query)
                && best
                    .as_ref()
                    .is_none_or(|(previous, _)| degrees > *previous)
            {
                *best = Some((degrees, label.clone()));
            }
        }
    }

    pub(super) fn peak(&self, zone: &str) -> Option<(i16, &str)> {
        let (degrees, source) = self.peak.get(&zone.trim().to_ascii_lowercase())?.as_ref()?;
        Some((*degrees, source))
    }
}
