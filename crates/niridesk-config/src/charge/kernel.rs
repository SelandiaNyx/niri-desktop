//! Dynamic, bounded power_supply discovery and a single current threshold
//! write. Names and percentages come from the kernel, not a cached battery
//! list. Multiple system batteries are inspectable, not writable: drivers
//! may route an apparently per-slot attribute to a shared controller.

mod class;
mod mode;
#[cfg(test)]
mod tests;

use super::{Battery, Block, Inventory, Key, Mode, Reading, percentage};
use crate::{
    proof::{self, Operation},
    sysfs::{DIR, DIRECT, Identity, Sysfs, bytes, changed, denied, identity},
};
use class::Supply;
use rustix::fs::{Dir, Mode as FsMode, OFlags, openat2};
use std::{
    ffi::OsStr,
    fs::File,
    io::{self, ErrorKind, Write},
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
};

const MAX_SUPPLIES: usize = 128;
const MAX_BATTERIES: usize = 16;
const END: &str = "charge_control_end_threshold";
const START: &str = "charge_control_start_threshold";
const OLD_END: &str = "charge_stop_threshold";
const OLD_START: &str = "charge_start_threshold";

struct Class {
    kernel: Sysfs,
    entries: File,
}

/// A missing threshold is distinct from a malformed percentage. Some
/// ThinkPad kernels expose both old and new names for one setting. A
/// mismatch cannot be safely treated as an independent second policy.
fn pair(primary: Option<&str>, alias: Option<&str>) -> Option<Option<u8>> {
    match (primary, alias) {
        (None, None) => Some(None),
        (Some(a), Some(b)) if a != b => None,
        (Some(raw), _) | (None, Some(raw)) => percentage(raw).map(Some),
    }
}

impl Class {
    fn open(kernel: Sysfs) -> io::Result<Self> {
        let entries = openat2(
            &kernel.sys,
            "class/power_supply",
            DIR | OFlags::RDONLY,
            FsMode::empty(),
            DIRECT,
        )?;
        Ok(Self {
            kernel,
            entries: entries.into(),
        })
    }

    fn inspect(
        &self,
        key: Key,
        supply: &Supply,
        show: bool,
        sleep: [Option<u64>; 2],
    ) -> (Battery, Option<Identity>) {
        let dir = &supply.dir;
        let read = |leaf| self.optional(dir, leaf);
        let capacity = if show {
            self.kernel
                .read(dir, "capacity")
                .and_then(|s| percentage(&s))
        } else {
            None
        };
        let file = self.attribute(dir, END);
        let endpoint = file.as_ref().ok().and_then(Option::as_ref);
        let attr = endpoint.and_then(|f| identity(f).ok());
        let end = endpoint.map(bytes).transpose();
        let old_end = read(OLD_END);
        let start = read(START);
        let old_start = read(OLD_START);
        let parse_pair = |one: &io::Result<Option<String>>, two: &io::Result<Option<String>>| {
            pair(one.as_ref().ok()?.as_deref(), two.as_ref().ok()?.as_deref())
        };
        let high = if file.is_ok() {
            parse_pair(&end, &old_end)
        } else {
            None
        };
        let low = parse_pair(&start, &old_start);
        let kind = read("charge_type");
        let types = read("charge_types");
        let behaviour = read("charge_behaviour");
        let mode = match (&kind, &types, &behaviour) {
            (Ok(k), Ok(ts), Ok(b)) => mode::inspect(k.as_deref(), ts.as_deref(), b.as_deref()),
            _ => Mode::Unknown,
        };
        let action = (|| {
            let unverified = Block::Unverified;
            if file.is_err() {
                return Err(unverified);
            }
            if endpoint.is_none() {
                return Err(match high {
                    Some(Some(_)) => Block::LegacyOnly,
                    Some(None) => Block::Unsupported,
                    None => unverified,
                });
            }
            let end_file = endpoint.ok_or(unverified)?;
            let end = high.flatten().ok_or(Block::Inconsistent)?;
            let canonical_start = start.as_ref().ok().is_some_and(Option::is_some);
            let start = low.ok_or(Block::Inconsistent)?;
            if mode == Mode::Unknown {
                return Err(unverified);
            }
            if mode == Mode::Other {
                return Err(Block::OtherMode);
            }
            let meta = end_file.metadata().map_err(|_| unverified)?;
            if !self.kernel.writable || meta.mode() & 0o7777 != 0o644 {
                return Err(Block::ReadOnly);
            }
            let attr = attr.ok_or(unverified)?;
            let dev = identity(dir).map_err(|_| unverified)?;
            // Dynamic energy/status, model names and serials are not policy.
            // Bind the endpoint, presence of aliases and the currently
            // selected driver mode. The numeric pair is bound by Reading.
            let context = format!(
                "{dev:?}:{attr:?}:{sleep:?}:{canonical_start}:{:?}:{:?}:{}:{}:{:?}:{:?}:{:?}",
                supply.scope,
                supply.present,
                old_start.ok().flatten().is_some(),
                old_end.ok().flatten().is_some(),
                kind.ok(),
                types.ok(),
                behaviour.ok(),
            );
            let identity = proof::content(&key.scope(), Some(&context));
            Reading::from_identity(key.clone(), identity, start, end).ok_or(Block::Inconsistent)
        })();
        (
            Battery {
                key,
                capacity,
                end: high.flatten(),
                start: low.flatten(),
                mode,
                action,
            },
            attr,
        )
    }

    fn inventory(&self, show: bool) -> io::Result<(Inventory, Option<Identity>)> {
        let sleep = self.kernel.sleep_counters();
        let mut dir = Dir::read_from(&self.entries)?;
        let mut devices = Vec::new();
        let mut attr = None;
        let mut partial = false;
        for n in 0..=MAX_SUPPLIES {
            let Some(entry) = dir.read() else { break };
            let entry = entry?;
            let name = OsStr::from_bytes(entry.file_name().to_bytes());
            if matches!(name.as_bytes(), b"." | b"..") {
                continue;
            }
            if n == MAX_SUPPLIES || devices.len() == MAX_BATTERIES {
                partial = true;
                break;
            }
            let supply = match self.supply(name) {
                Ok(Some(v)) => v,
                Ok(None) => continue,
                Err(_) => {
                    partial = true;
                    continue;
                }
            };
            let Some(key) = name.to_str().and_then(Key::new) else {
                partial = true;
                continue;
            };
            let (battery, stamp) = self.inspect(key, &supply, show, sleep);
            // A hot-unplug must invalidate the review even if the visible
            // slot reappears under exactly the same string.
            if identity(&supply.dir)? != identity(&self.supply(name)?.ok_or_else(changed)?.dir)? {
                return Err(changed());
            }
            attr = stamp;
            devices.push(battery);
        }
        if sleep != self.kernel.sleep_counters() {
            return Err(changed());
        }
        if devices.len() > 1 || partial {
            attr = None;
            let reason = if devices.len() > 1 {
                Block::Multiple
            } else {
                Block::Unverified
            };
            for device in &mut devices {
                device.action = Err(reason);
            }
        }
        devices.sort_by(|a, b| a.key.name().cmp(b.key.name()));
        Ok((Inventory { devices, partial }, attr))
    }

    fn observe(&self, key: &Key) -> io::Result<(Reading, Identity)> {
        let (mut list, stamp) = self.inventory(false)?;
        let battery = list.devices.pop().ok_or_else(changed)?;
        if battery.key != *key || list.partial || !list.devices.is_empty() {
            return Err(changed());
        }
        Ok((
            battery.action.map_err(|_| denied())?,
            stamp.ok_or_else(changed)?,
        ))
    }

    fn change(&self, old: &Reading, next: &Reading) -> io::Result<()> {
        if old.change(next.end(), Operation::Undo).as_ref() != Some(next) {
            return Err(denied());
        }
        let key = old.key();
        let supply = self.supply(OsStr::new(key.name()))?.ok_or_else(changed)?;
        let mut writer = self.kernel.node(&supply.dir, END, true)?;
        let (now, attr) = self.observe(key)?;
        if now != *old || attr != identity(&writer)? {
            return Err(changed());
        }
        // Never retry a short write. The controller might have acted and
        // a different battery could already be occupying the same slot.
        let body = format!("{}\n", next.end());
        if writer.write(body.as_bytes())? != body.len() {
            return Err(ErrorKind::WriteZero.into());
        }
        Ok(())
    }
}

pub fn scan() -> io::Result<Inventory> {
    Class::open(Sysfs::system()?)?
        .inventory(true)
        .map(|(report, _)| report)
}

pub fn observe(key: &Key) -> io::Result<Reading> {
    Class::open(Sysfs::system()?)?.observe(key).map(|(v, _)| v)
}

pub fn change(old: &Reading, next: &Reading) -> io::Result<()> {
    Class::open(Sysfs::system()?)?.change(old, next)
}
