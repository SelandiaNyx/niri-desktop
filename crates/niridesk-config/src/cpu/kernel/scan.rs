//! Fixed CPUFreq directories only. No cpuN/cpufreq symlink fallback is
//! allowed for a privileged write. The policy number need not be online.
//! Match the complete online mask against the exported affected members
//! and the complete set of related members before enabling any edit.

use super::super::{
    Key,
    protocol::{index, token},
};
use crate::sysfs::{DIR, DIRECT, Identity, Sysfs, bytes, denied, identity};
use rustix::fs::{Dir, Mode, OFlags, openat2};
use std::{
    collections::BTreeSet,
    fs::File,
    io::{self, ErrorKind},
    os::unix::fs::MetadataExt,
};

// Bound allocation by count, never by the largest processor index. Linux
// sysfs values are separately bounded to one page by the shared reader.
const MAX_MEMBERS: usize = 8192;

fn directory(kernel: &Sysfs, parent: &File, name: &str) -> io::Result<File> {
    let dir = File::from(openat2(
        parent,
        name,
        DIR | OFlags::RDONLY,
        Mode::empty(),
        DIRECT,
    )?);
    let info = dir.metadata()?;
    if info.uid() != kernel.uid || info.gid() != kernel.gid || info.mode() & 0o022 != 0 {
        return Err(denied());
    }
    Ok(dir)
}

fn optional<T>(value: io::Result<T>) -> io::Result<Option<T>> {
    match value {
        Ok(data) => Ok(Some(data)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Attribute {
    pub node: Identity,
    pub writable: bool,
    pub value: String,
}

impl Attribute {
    fn read(kernel: &Sysfs, dir: &File, name: &'static str) -> io::Result<Self> {
        let file = kernel.node(dir, name, false)?;
        let mode = file.metadata()?.mode() & 0o7777;
        // A privileged observation cannot use a setting that the same
        // caller couldn't read again after authorization.
        if mode & 0o004 == 0 {
            return Err(denied());
        }
        Ok(Self {
            node: identity(&file)?,
            writable: kernel.writable && mode == 0o644,
            value: bytes(&file)?,
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Field {
    pub key: Key,
    pub attr: Attribute,
    pub list: Option<Attribute>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Policy {
    pub id: u32,
    pub dir: Identity,
    pub driver: Attribute,
    pub online: Vec<u32>,
    pub related: Vec<u32>,
    pub governor: Field,
    pub preference: Option<Field>,
    pub boost: Option<Field>,
}

impl Policy {
    pub fn fields(&self) -> impl Iterator<Item = &Field> {
        std::iter::once(&self.governor)
            .chain(&self.preference)
            .chain(&self.boost)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct State {
    pub cpu: Identity,
    pub freq: Identity,
    pub intel: Option<Identity>,
    pub sleep: [Option<u64>; 2],
    pub online: Vec<u32>,
    pub present: Vec<u32>,
    pub policies: Vec<Policy>,
    pub globals: Vec<Field>,
    pub floor: Option<Attribute>,
    pub turbo_pct: Option<Attribute>,
    pub offline: Vec<(u32, Identity, Vec<u32>)>,
    pub partial: bool,
}

// CPUFreq exports space-separated decimal members. In contrast the CPU
// subsystem uses a compact list of inclusive ranges like 0,2-5,11.
pub(super) fn processors(text: &str, ranges: bool) -> Option<Vec<u32>> {
    let mut result = Vec::new();
    if text.is_empty() && !ranges {
        return Some(result);
    }
    let separator = if ranges { ',' } else { ' ' };
    for part in text.split(separator) {
        let (start, end) = if ranges && let Some((a, b)) = part.split_once('-') {
            (index(a)?, index(b)?)
        } else {
            let id = index(part)?;
            (id, id)
        };
        if end < start
            || (end - start) as usize >= MAX_MEMBERS - result.len()
            || result.last().is_some_and(|previous| *previous >= start)
        {
            return None;
        }
        result.extend(start..=end);
    }
    Some(result)
}

fn members(kernel: &Sysfs, dir: &File, name: &'static str, ranges: bool) -> io::Result<Vec<u32>> {
    let raw = Attribute::read(kernel, dir, name)?.value;
    processors(raw.trim_end_matches(' '), ranges).ok_or_else(denied)
}

enum Member {
    Offline(Identity, Vec<u32>),
    Active(Box<Policy>),
}

fn policy(kernel: &Sysfs, freq: &File, id: u32) -> io::Result<Member> {
    let dir = directory(kernel, freq, &format!("policy{id}"))?;
    let stamp = identity(&dir)?;
    let online = members(kernel, &dir, "affected_cpus", false)?;
    let related = members(kernel, &dir, "related_cpus", false)?;
    if related.binary_search(&id).is_err() {
        return Err(denied());
    }
    if online.is_empty() {
        return Ok(Member::Offline(stamp, related));
    }
    let read = |name| Attribute::read(kernel, &dir, name);
    let driver = read("scaling_driver")?;
    if !token(&driver.value) {
        return Err(denied());
    }
    let governor = Field {
        key: Key::Governor(id),
        attr: read("scaling_governor")?,
        list: optional(read("scaling_available_governors"))?,
    };
    let preference = optional(read("energy_performance_preference"))?;
    let choices = optional(read("energy_performance_available_preferences"))?;
    // If only the choice list exists, EPP cannot be ruled out. Do not
    // silently turn its governor into a tunable independent endpoint.
    if preference.is_none() && choices.is_some() {
        return Err(denied());
    }
    let preference = preference.map(|attr| Field {
        key: Key::Preference(id),
        attr,
        list: choices,
    });
    let boost = optional(read("boost"))?.map(|attr| Field {
        key: Key::Boost(id),
        attr,
        list: None,
    });
    Ok(Member::Active(Box::new(Policy {
        id,
        dir: stamp,
        driver,
        online,
        related,
        governor,
        preference,
        boost,
    })))
}

fn ids(freq: &File) -> io::Result<Vec<u32>> {
    let mut keys = BTreeSet::new();
    let mut stream = Dir::read_from(freq)?;
    for _ in 0..MAX_MEMBERS + 256 {
        let Some(entry) = stream.read() else {
            return Ok(keys.into_iter().collect());
        };
        let entry = entry?;
        let name = std::str::from_utf8(entry.file_name().to_bytes()).map_err(|_| denied())?;
        let Some(raw) = name.strip_prefix("policy") else {
            continue;
        };
        if keys.len() >= MAX_MEMBERS || !keys.insert(index(raw).ok_or_else(denied)?) {
            return Err(denied());
        }
    }
    Err(denied())
}

impl State {
    pub fn read(kernel: &Sysfs) -> io::Result<Self> {
        let cpu = directory(kernel, &kernel.sys, "devices/system/cpu")?;
        let freq = directory(kernel, &cpu, "cpufreq")?;
        let intel = optional(directory(kernel, &cpu, "intel_pstate"))?;
        let mut state = Self {
            cpu: identity(&cpu)?,
            freq: identity(&freq)?,
            intel: intel.as_ref().map(identity).transpose()?,
            sleep: kernel.sleep_counters(),
            online: members(kernel, &cpu, "online", true)?,
            present: members(kernel, &cpu, "present", true)?,
            policies: Vec::new(),
            globals: Vec::new(),
            floor: None,
            turbo_pct: None,
            offline: Vec::new(),
            partial: false,
        };
        if let Some(intel) = &intel {
            let read = |name| optional(Attribute::read(kernel, intel, name));
            if let Some(attr) = read("no_turbo")? {
                state.globals.push(Field {
                    key: Key::NoTurbo,
                    attr,
                    list: None,
                });
                state.floor = read("min_perf_pct")?;
                state.turbo_pct = read("turbo_pct")?;
            }
        }
        if let Some(attr) = optional(Attribute::read(kernel, &freq, "boost"))? {
            state.globals.push(Field {
                key: Key::GlobalBoost,
                attr,
                list: None,
            });
        }

        let mut covered = BTreeSet::new();
        let mut active = BTreeSet::new();
        let mut distinct = BTreeSet::new();
        for id in ids(&freq)? {
            let (online, related) = match policy(kernel, &freq, id) {
                Ok(Member::Active(p)) => {
                    state.policies.push(*p);
                    let row = state.policies.last().ok_or_else(denied)?;
                    (&row.online[..], &row.related[..])
                }
                Ok(Member::Offline(dir, cpus)) => {
                    state.offline.push((id, dir, cpus.clone()));
                    for cpu in cpus {
                        state.partial |=
                            !covered.insert(cpu) || state.online.binary_search(&cpu).is_ok();
                    }
                    continue;
                }
                Err(_) => {
                    state.partial = true;
                    continue;
                }
            };
            for cpu in online {
                state.partial |= related.binary_search(cpu).is_err() || !active.insert(*cpu);
            }
            for cpu in related {
                state.partial |= !covered.insert(*cpu);
            }
        }
        for endpoint in state.fields() {
            if !distinct.insert(endpoint.attr.node) {
                return Err(denied());
            }
        }
        state.partial |= !active.into_iter().eq(state.online.iter().copied())
            || !covered.into_iter().eq(state.present.iter().copied());
        Ok(state)
    }

    pub fn fields(&self) -> impl Iterator<Item = &Field> {
        self.policies
            .iter()
            .flat_map(Policy::fields)
            .chain(self.globals.iter())
    }
}

pub(super) fn pin(kernel: &Sysfs, key: Key) -> io::Result<File> {
    let cpu = directory(kernel, &kernel.sys, "devices/system/cpu")?;
    let dir = if let Some(id) = key.policy() {
        let freq = directory(kernel, &cpu, "cpufreq")?;
        directory(kernel, &freq, &format!("policy{id}"))?
    } else if key == Key::NoTurbo {
        directory(kernel, &cpu, "intel_pstate")?
    } else {
        directory(kernel, &cpu, "cpufreq")?
    };
    kernel.node(&dir, key.attribute(), true)
}
