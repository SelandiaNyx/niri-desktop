//! Shared passive temperature inputs for telemetry and Rail. Identify the
//! source from static sysfs names before any driver query. O_PATH pins the
//! directory across class-index reuse. A pin never grants permission to poll
//! storage, an unrecognized sensor or a runtime-suspended graphics card.

use super::gpu_power::hwmon_allowed;
use crate::hardware_control::{SensorCategory, classify_hwmon_chip};
use rustix::fs::{Mode, OFlags, ResolveFlags, open, openat2};
use std::fs::{self, File};
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

const DIRECTORY: OFlags = OFlags::PATH.union(OFlags::DIRECTORY).union(OFlags::CLOEXEC);
const BELOW: ResolveFlags = ResolveFlags::BENEATH
    .union(ResolveFlags::NO_XDEV)
    .union(ResolveFlags::NO_MAGICLINKS);

/// Kernel class links legitimately point into /sys/devices. Pin their
/// resolved directory before checking its name. A reused index must never
/// change which device receives the subsequent input read.
fn directory(root: &File, relative: &Path) -> Option<File> {
    retry_lookup(|| openat2(root, relative, DIRECTORY, Mode::empty(), BELOW))
        .ok()
        .map(File::from)
}

/// Normal class links contain "..". A concurrent rename may prevent the
/// kernel from proving confinement and return EAGAIN, even for a different
/// directory. Repeat the same pinned lookup with identical resolve flags.
/// A permanent error or sustained churn makes only this sensor unavailable.
fn retry_lookup<T>(mut lookup: impl FnMut() -> rustix::io::Result<T>) -> rustix::io::Result<T> {
    for _ in 0..3 {
        match lookup() {
            Err(rustix::io::Errno::AGAIN) => continue,
            outcome => return outcome,
        }
    }
    lookup()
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

pub(crate) struct Sensor {
    dir: File,
    class_path: PathBuf,
    name_key: &'static str,
    name: String,
    input: &'static str,
}

impl Sensor {
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    fn current(&self) -> bool {
        let Ok(actual) = fs::metadata(&self.class_path) else {
            return false;
        };
        self.dir
            .metadata()
            .is_ok_and(|pinned| (actual.dev(), actual.ino()) == (pinned.dev(), pinned.ino()))
    }

    /// Read the selected input from the same directory that supplied its
    /// name. A cached CPU source can outlive a suspend or driver reload.
    /// Recheck the name and power policy before every dynamic read, and
    /// discard samples from a directory detached during the operation.
    pub(crate) fn millidegrees(&self) -> Option<i64> {
        if !self.current()
            || attribute(&self.dir, self.name_key).as_ref() != Some(&self.name)
            || !hwmon_allowed(&pinned(&self.dir), &self.name)
        {
            return None;
        }
        let value = attribute(&self.dir, self.input)?.parse().ok()?;
        self.current().then_some(value)
    }

    /// Existing snapshots include a display label. Derive it from the
    /// sensor and its class index without reading a model or a serial.
    pub(super) fn label(&self) -> String {
        let id = self
            .class_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        format!("{}:{id}", self.name)
    }
}

pub(crate) struct Sources<'a> {
    root: &'a Path,
    sys: File,
}

impl<'a> Sources<'a> {
    pub(crate) fn open(root: &'a Path) -> Option<Self> {
        let fd = open(root, DIRECTORY | OFlags::NOFOLLOW, Mode::empty()).ok()?;
        Some(Self {
            root,
            sys: File::from(fd),
        })
    }

    pub(crate) fn zones(&self, visit: impl FnMut(Sensor)) {
        self.scan("class/thermal", "thermal_zone", "type", "temp", visit)
    }

    pub(crate) fn hwmon(&self, visit: impl FnMut(Sensor)) {
        self.scan("class/hwmon", "hwmon", "name", "temp1_input", visit)
    }

    fn scan(
        &self,
        class: &str,
        prefix: &str,
        name_key: &'static str,
        input: &'static str,
        mut visit: impl FnMut(Sensor),
    ) {
        let Some(class_dir) = directory(&self.sys, Path::new(class)) else {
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
            let relative = Path::new(class).join(node);
            let Some(dir) = directory(&self.sys, &relative) else {
                continue;
            };
            let Some(name) = attribute(&dir, name_key) else {
                continue;
            };
            if eligible(&name.to_ascii_lowercase()) {
                visit(Sensor {
                    dir,
                    class_path: self.root.join(relative),
                    name_key,
                    name,
                    input,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::retry_lookup;
    use rustix::io::Errno;

    #[test]
    fn class_resolution_retries_only_a_bounded_transient_rename() {
        let mut calls = 0;
        let result = retry_lookup(|| {
            calls += 1;
            if calls < 3 {
                Err(Errno::AGAIN)
            } else {
                Ok("pinned")
            }
        });
        assert_eq!((result, calls), (Ok("pinned"), 3));
        for (error, limit) in [
            (Errno::AGAIN, 4),
            (Errno::XDEV, 1),
            (Errno::ACCESS, 1),
            (Errno::NOENT, 1),
            (Errno::LOOP, 1),
        ] {
            let mut calls = 0;
            let result = retry_lookup::<()>(|| {
                calls += 1;
                Err(error)
            });
            assert_eq!((result, calls), (Err(error), limit));
        }
    }
}
