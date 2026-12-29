//! USB sysfs only. Resolve the kernel's relative USB bus link under a
//! verified /sys mount, then open every attribute relative to the selected
//! physical device. No /dev access, serial, descriptors or control transfers.
//! The kernel's runtime policy is not evidence of the current sleep state.

use super::{Block, Device, Field, Inventory, Key, Reading, Runtime};
use crate::{
    proof,
    sysfs::{DIR, DIRECT, Identity, Sysfs, bytes, changed, denied, identity},
};
use rustix::fs::{Dir, Mode, OFlags, openat2, readlinkat};
use std::{
    fs::File,
    io::{self, ErrorKind, Write},
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Component, Path},
};

const ENTRIES: usize = 4096;
const DEVICES: usize = 256;

struct Tree {
    kernel: Sysfs,
    bus: File,
}
impl Tree {
    fn system() -> io::Result<Self> {
        Self::from_kernel(Sysfs::system()?)
    }
    #[cfg(test)]
    fn open(sys: File, uid: u32, gid: u32, writable: bool) -> io::Result<Self> {
        Self::from_kernel(Sysfs {
            sys,
            uid,
            gid,
            writable,
        })
    }
    fn from_kernel(kernel: Sysfs) -> io::Result<Self> {
        let bus = openat2(
            &kernel.sys,
            "bus/usb/devices",
            DIR | OFlags::RDONLY,
            Mode::empty(),
            DIRECT,
        )?;
        Ok(Self {
            kernel,
            bus: bus.into(),
        })
    }

    fn device(&self, key: &Key) -> io::Result<File> {
        // /sys/bus/usb/devices/1-2.3 -> ../../../devices/.../usb1/1-2/1-2.3
        // Do not follow a synthetic absolute link, device alias or bind
        // mount. Bus IDs do not grant access to any other sysfs subtree.
        let link = readlinkat(&self.bus, key.id(), Vec::new())?;
        let tail = link
            .to_bytes()
            .strip_prefix(b"../../../devices/")
            .ok_or_else(denied)?;
        let tail = Path::new(std::ffi::OsStr::from_bytes(tail));
        if !tail.components().all(|c| matches!(c, Component::Normal(_))) {
            return Err(denied());
        }
        let (bus, ports) = key.id().split_once('-').ok_or_else(denied)?;
        let mut expected = std::path::PathBuf::from(format!("usb{bus}"));
        let mut parent = format!("{bus}-");
        for part in ports.split('.') {
            parent.push_str(part);
            expected.push(&parent);
            parent.push('.');
        }
        if !tail.ends_with(expected) {
            return Err(denied());
        }
        let dev = File::from(openat2(
            &self.kernel.sys,
            Path::new("devices").join(tail),
            DIR | OFlags::PATH,
            Mode::empty(),
            DIRECT,
        )?);
        let meta = dev.metadata()?;
        if meta.uid() != self.kernel.uid || meta.mode() & 0o022 != 0 {
            return Err(denied());
        }
        Ok(dev)
    }

    fn capture(&self, key: &Key, labels: bool) -> io::Result<Option<Captured>> {
        let sleep = self.kernel.sleep_counters();
        let dir = self.device(key)?;
        let read = |name| self.kernel.read(&dir, name);
        let class = read("bDeviceClass").and_then(|v| hex(&v, 2));
        let children = read("maxchild").and_then(|n| n.parse::<u16>().ok());
        if class == Some(9) || children.is_some_and(|n| n > 0) {
            return Ok(None);
        }
        let ids = read("idVendor")
            .and_then(|v| hex(&v, 4))
            .zip(read("idProduct").and_then(|v| hex(&v, 4)));
        let field = key.field();
        let control = field == Field::Control;
        let runtime = match control
            .then(|| read("power/runtime_status"))
            .flatten()
            .as_deref()
        {
            Some("active") => Runtime::Active,
            Some("suspended") => Runtime::Suspended,
            Some("suspending" | "resuming") => Runtime::Transition,
            Some("unsupported") => Runtime::Unsupported,
            Some("error") => Runtime::Failed,
            _ => Runtime::Unknown,
        };
        let delay_ms = if control {
            read("power/autosuspend_delay_ms").and_then(|n| n.parse().ok())
        } else {
            None
        };
        let node = self.kernel.node(&dir, field.path(), false);
        let absent = node
            .as_ref()
            .is_err_and(|e| e.kind() == ErrorKind::NotFound);
        let raw = node.as_ref().ok().and_then(|f| bytes(f).ok());
        let value = raw.as_ref().and_then(|s| field.parse(s));
        let bus = read("busnum");
        let port = read("devpath");
        let number = read("devnum")
            .and_then(|s| s.parse::<u8>().ok())
            .filter(|n| (2..=127).contains(n));
        let authorized = read("authorized").as_deref() == Some("1");
        let attr_id = node.as_ref().ok().and_then(|f| identity(f).ok());
        let dev_id = identity(&dir)?;
        let action = (|| {
            if absent || raw.as_deref() == Some("") || runtime == Runtime::Unsupported {
                return Err(Block::Unsupported);
            }
            let (vid, pid) = ids.ok_or(Block::Unverified)?;
            let class = class.ok_or(Block::Unverified)?;
            let addr = number.ok_or(Block::Unverified)?;
            let (device, inode) = attr_id.ok_or(Block::Unverified)?;
            let value = value.ok_or(Block::Unverified)?;
            if !authorized
                || children != Some(0)
                || bus.as_deref().zip(port.as_deref()) != key.id().split_once('-')
                || (control
                    && (delay_ms.is_none()
                        || matches!(runtime, Runtime::Unknown | Runtime::Failed)))
            {
                return Err(Block::Unverified);
            }
            let mode = node
                .as_ref()
                .ok()
                .and_then(|n| n.metadata().ok())
                .map(|m| m.mode() & 0o7777);
            if !self.kernel.writable || mode != Some(0o644) {
                return Err(Block::ReadOnly);
            }
            // Never bind volatile runtime_status. A suspended device can wake
            // while authorization is pending. The configured delay matters
            // to control only. Negative values independently inhibit sleep.
            let raw = format!(
                "{}:{}:{device}:{inode}:{vid}:{pid}:{class}:{addr}:{delay_ms:?}:{sleep:?}",
                dev_id.0, dev_id.1
            );
            Reading::from_identity(key.clone(), proof::content(&key.scope(), Some(&raw)), value)
                .ok_or(Block::Unverified)
        })();
        let label = |name| {
            if labels {
                sanitize(&read(name).unwrap_or_default())
            } else {
                String::new()
            }
        };
        let device = Device {
            key: key.clone(),
            ids,
            product: label("product"),
            manufacturer: label("manufacturer"),
            value,
            runtime,
            delay_ms,
            action,
        };
        if identity(&self.device(key)?)? != dev_id || self.kernel.sleep_counters() != sleep {
            return Err(changed());
        }
        Ok(Some(Captured { device, attr_id }))
    }

    fn inventory(&self, field: Field) -> io::Result<Inventory> {
        let mut devices = Vec::new();
        let mut partial = false;
        let mut dir = Dir::read_from(&self.bus)?;
        for index in 0..=ENTRIES {
            let Some(entry) = dir.read() else { break };
            let entry = entry?;
            if index == ENTRIES {
                partial = true;
                break;
            }
            let Ok(id) = entry.file_name().to_str() else {
                partial = true;
                continue;
            };
            let Some(key) = Key::new(id, field) else {
                continue;
            };
            if devices.len() == DEVICES {
                partial = true;
                break;
            }
            match self.capture(&key, true) {
                Ok(Some(capture)) => devices.push(capture.device),
                Ok(None) => (),
                Err(_) => partial = true,
            }
        }
        devices.sort_by(|a, b| a.key.id().cmp(b.key.id()));
        Ok(Inventory { devices, partial })
    }

    fn change(&self, before: &Reading, after: &Reading) -> io::Result<()> {
        if &before.opposite() != after {
            return Err(denied());
        }
        let mut file = self.compare_writer(before)?;
        let body = format!("{}\n", after.value().text());
        if file.write(body.as_bytes())? != body.len() {
            return Err(ErrorKind::WriteZero.into());
        }
        Ok(())
    }

    fn compare_writer(&self, before: &Reading) -> io::Result<File> {
        let key = before.key();
        let dir = self.device(key)?;
        let file = self.kernel.node(&dir, key.field().path(), true)?;
        let current = self.capture(key, false)?.ok_or_else(changed)?;
        if current.attr_id != Some(identity(&file)?) || current.device.action.as_ref() != Ok(before)
        {
            return Err(changed());
        }
        Ok(file)
    }
}

struct Captured {
    device: Device,
    attr_id: Option<Identity>,
}

fn hex(v: &str, size: usize) -> Option<u16> {
    if v.len() != size || !v.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u16::from_str_radix(v, 16).ok()
}

fn sanitize(text: &str) -> String {
    text.chars().take(128)
        .filter(|c| !matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'))
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn scan(field: Field) -> io::Result<Inventory> {
    Tree::system()?.inventory(field)
}

pub fn observe(key: &Key) -> io::Result<Reading> {
    Tree::system()?
        .capture(key, false)?
        .ok_or_else(changed)?
        .device
        .action
        .map_err(|_| denied())
}

/// Used only by the authenticated writer. Never truncate, open a second
/// path for fallback, or split a write across syscalls. A hot-unplug
/// invalidates this descriptor instead of redirecting it to a new device.
pub fn change(before: &Reading, after: &Reading) -> io::Result<()> {
    Tree::system()?.change(before, after)
}

#[cfg(test)]
mod tests;
