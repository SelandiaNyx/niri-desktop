//! Resolve time daemons from systemd's ntp-units.d order and a bounded
//! inventory of known Arch packages. The directory is a preference, never
//! authority. Unknown services are not guessed, and the service manager
//! independently verifies package ownership, aliases, state and links.

use super::{TimeSyncField, TimeSyncIssue as E};
use crate::systemd_ctrl::read_systemctl;
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::ErrorKind,
    os::unix::fs::MetadataExt,
    path::Path,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Provider {
    pub(super) unit: &'static str,
    pub(super) package: &'static str,
}

// Never treat a utility, alias, one-shot clock adjustment or a user-provided
// .list record as the service of a trusted package.
const PROVIDERS: [Provider; 4] = [
    Provider {
        unit: "systemd-timesyncd.service",
        package: "systemd",
    },
    Provider {
        unit: "chronyd.service",
        package: "chrony",
    },
    Provider {
        unit: "ntpd.service",
        package: "ntp",
    },
    Provider {
        unit: "openntpd.service",
        package: "openntpd",
    },
];

fn provider(name: &str) -> Result<Provider, E> {
    PROVIDERS
        .into_iter()
        .find(|p| p.unit == name)
        .ok_or(E::Custom)
}

fn order(files: BTreeMap<String, String>) -> Result<Vec<Provider>, E> {
    let mut selected = Vec::new();
    for raw in files.into_values() {
        for line in raw.lines() {
            let value = line.trim_matches([' ', '\t']);
            if value.is_empty() || value.starts_with('#') {
                continue;
            }
            let item = provider(value)?;
            if !selected.contains(&item) {
                selected.push(item);
            }
        }
    }
    Ok(selected)
}

fn preferences() -> Result<Vec<Provider>, E> {
    let mut files = BTreeMap::new();
    // The first directory containing a basename wins. Then sort the chosen
    // names lexicographically. Explicitly masked records stay masked.
    for dir in [
        "/etc/systemd/ntp-units.d",
        "/run/systemd/ntp-units.d",
        "/usr/local/lib/systemd/ntp-units.d",
        "/usr/lib/systemd/ntp-units.d",
    ] {
        let dir = Path::new(dir);
        match dir.symlink_metadata() {
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Ok(_)
                if dir.ancestors().all(|p| {
                    p.symlink_metadata()
                        .is_ok_and(|m| m.is_dir() && m.uid() == 0 && m.mode() & 0o022 == 0)
                }) => {}
            _ => return Err(E::Custom),
        }
        for (i, entry) in fs::read_dir(dir).map_err(|_| E::Unavailable)?.enumerate() {
            if i >= 128 {
                return Err(E::Custom);
            }
            let entry = entry.map_err(|_| E::Unavailable)?;
            let name = entry.file_name().into_string().map_err(|_| E::Custom)?;
            if !name.ends_with(".list") || name.starts_with('.') || files.contains_key(&name) {
                continue;
            }
            let path = entry.path();
            if entry.file_type().map_err(|_| E::Unavailable)?.is_symlink() {
                if fs::read_link(path).ok().as_deref() != Some(Path::new("/dev/null")) {
                    return Err(E::Custom);
                }
                files.insert(name, String::new());
                continue;
            }
            let (meta, raw) =
                crate::fs_safe::read_string_with_metadata_bounded_strict(&path, 16 * 1024, true)
                    .map_err(|_| E::Custom)?;
            if meta.uid() != 0 || meta.mode() & 0o022 != 0 || meta.nlink() != 1 {
                return Err(E::Custom);
            }
            files.insert(name, raw);
        }
    }
    order(files)
}

#[derive(Deserialize)]
struct Installed {
    #[serde(alias = "unit")]
    unit_file: String,
    state: String,
}

#[derive(Deserialize)]
struct Running {
    unit: String,
    load: String,
    active: String,
    sub: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Service {
    pub(super) running: bool,
    pub(super) startup: Option<bool>,
}
impl Service {
    pub(super) fn get(self, field: TimeSyncField) -> Option<bool> {
        match field {
            TimeSyncField::Running => Some(self.running),
            TimeSyncField::Startup => self.startup,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Inventory {
    order: Vec<Provider>,
    pub(super) entries: BTreeMap<Provider, Service>,
}

impl Inventory {
    pub(super) fn parse(order: Vec<Provider>, files: &str, loaded: &str) -> Result<Self, E> {
        let mut entries = BTreeMap::new();
        let mut installed = BTreeSet::new();
        for row in serde_json::from_str::<Vec<Installed>>(files).map_err(|_| E::Unavailable)? {
            let item = provider(&row.unit_file)?;
            if !installed.insert(item) {
                return Err(E::Custom);
            }
            let startup = match row.state.as_str() {
                "enabled" => Some(true),
                "disabled" => Some(false),
                "masked" | "masked-runtime" => continue,
                "static" | "indirect" => None,
                _ => return Err(E::Custom),
            };
            entries.insert(
                item,
                Service {
                    running: false,
                    startup,
                },
            );
        }
        let mut seen = BTreeSet::new();
        for row in serde_json::from_str::<Vec<Running>>(loaded).map_err(|_| E::Unavailable)? {
            let item = provider(&row.unit)?;
            if !seen.insert(item) {
                return Err(E::Custom);
            }
            if matches!(row.load.as_str(), "not-found" | "masked")
                && row.active == "inactive"
                && !entries.contains_key(&item)
            {
                continue;
            }
            if row.load != "loaded" {
                return Err(E::Custom);
            }
            let entry = entries.get_mut(&item).ok_or(E::Custom)?;
            entry.running = match (row.active.as_str(), row.sub.as_str()) {
                ("active", "running") => true,
                ("inactive", "dead") => false,
                _ => return Err(E::Busy),
            };
        }
        Ok(Self { order, entries })
    }

    /// Keep the inspected service selected after its last active bit was
    /// switched off. Another daemon starting is a conflict, never consent
    /// to act on that other unit.
    pub(super) fn select(
        &self,
        preferred: Option<Provider>,
        aggregate: Option<bool>,
    ) -> Result<Provider, E> {
        let mut used = self
            .entries
            .iter()
            .filter(|(_, s)| s.running || s.startup == Some(true));
        let first = used.next();
        if used.next().is_some() {
            return Err(E::Multiple);
        }
        if aggregate == Some(true) && !self.entries.values().any(|state| state.running) {
            return Err(E::Custom);
        }
        if let Some((p, _)) = first {
            return Ok(*p);
        }
        if let Some(p) = preferred.filter(|p| self.entries.contains_key(p)) {
            return Ok(p);
        }
        if let Some(p) = self.order.iter().find(|p| self.entries.contains_key(*p)) {
            return Ok(*p);
        }
        if self.entries.is_empty() {
            return Err(E::Missing);
        }
        Err(E::Custom)
    }

    pub(super) fn changed(
        &self,
        provider: Provider,
        field: TimeSyncField,
        value: bool,
    ) -> Result<Self, E> {
        let mut changed = self.clone();
        let state = changed.entries.get_mut(&provider).ok_or(E::Changed)?;
        if state.get(field) != Some(!value) {
            return Err(E::Changed);
        }
        match field {
            TimeSyncField::Running => state.running = value,
            TimeSyncField::Startup => state.startup = Some(value),
        }
        Ok(changed)
    }
}

pub(super) async fn inventory() -> Result<Inventory, E> {
    if !super::super::bus::local_system() {
        return Err(E::Unavailable);
    }
    let mut files = vec!["list-unit-files", "--type=service", "--output=json", "--"];
    let mut loaded = vec![
        "list-units",
        "--type=service",
        "--all",
        "--output=json",
        "--",
    ];
    for provider in PROVIDERS {
        files.push(provider.unit);
        loaded.push(provider.unit);
    }
    let (order, files, loaded) = tokio::join!(
        tokio::task::spawn_blocking(preferences),
        read_systemctl(false, &files, 64 * 1024),
        read_systemctl(false, &loaded, 64 * 1024)
    );
    Inventory::parse(
        order.map_err(|_| E::Unavailable)??,
        &files.map_err(|_| E::Unavailable)?,
        &loaded.map_err(|_| E::Unavailable)?,
    )
}

#[cfg(test)]
#[path = "provider_tests.rs"]
mod tests;
