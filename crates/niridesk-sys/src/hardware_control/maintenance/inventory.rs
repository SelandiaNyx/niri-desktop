//! Fixed, bounded list queries only. Do not start a service, query a
//! D-Bus activator or call the package manager on passive page entry.
//! Unavailable/failed states cannot be treated as an inactive switch.

use super::{MaintenanceField as Field, MaintenanceIssue as E, MaintenanceKind as Kind};
use crate::systemd_ctrl::read_systemctl;
use serde::Deserialize;

const OTHER: &str = "earlyoom.service";
const LIMIT: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Startup {
    Missing,
    Masked,
    Custom,
    Static,
    Off,
    On,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Run {
    Idle,
    Active,
    Failed,
    Busy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Entry {
    startup: Startup,
    running: Run,
}
impl Entry {
    pub(super) fn value(self, field: Field) -> Option<bool> {
        if self.startup == Startup::Missing {
            return None;
        }
        match field {
            Field::Running => match self.running {
                Run::Idle => Some(false),
                Run::Active => Some(true),
                Run::Busy | Run::Failed => None,
            },
            Field::Startup => match self.startup {
                Startup::On => Some(true),
                Startup::Off => Some(false),
                _ => None,
            },
        }
    }
    pub(super) fn matches(self, state: &crate::systemd_ctrl::ServiceStatus) -> bool {
        let installed = match self.startup {
            Startup::On => "enabled",
            Startup::Off => "disabled",
            Startup::Static => "static",
            _ => return false,
        };
        state.enablement == installed
            && match self.running {
                Run::Active => state.active == "active",
                Run::Idle => state.active == "inactive" && state.sub_state == "dead",
                _ => false,
            }
    }
    fn issue(self) -> Option<E> {
        match (self.startup, self.running) {
            (Startup::Missing, _) => Some(E::Missing),
            (Startup::Masked | Startup::Custom, _) => Some(E::Custom),
            (_, Run::Failed) => Some(E::Failed),
            (_, Run::Busy) => Some(E::Busy),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Inventory {
    pub primary: Entry,
    pub companion: Entry,
    competitor: Option<Entry>,
}
impl Inventory {
    pub(super) fn issue(&self, kind: Kind, field: Field) -> Option<E> {
        if let Some(reason) = self.primary.issue().or_else(|| self.companion.issue()) {
            return Some(reason);
        }
        if kind == Kind::Memory {
            // A vendor Also= socket and D-Bus alias form one install set.
            // A single-service switch cannot promise to restore them.
            if field == Field::Startup {
                return Some(E::PairedStartup);
            }
            if self.primary.running == Run::Idle
                && self.competitor.is_some_and(|other| {
                    other.startup != Startup::Missing
                        && (other.running != Run::Idle
                            || !matches!(other.startup, Startup::Off | Startup::Masked))
                })
            {
                return Some(E::Competing);
            }
        } else if self.companion.running == Run::Active {
            return Some(E::Busy);
        }
        if self.primary.value(field).is_none() {
            return Some(E::Linked);
        }
        None
    }

    pub(super) fn changed(&self, kind: Kind, field: Field, value: bool) -> Result<Self, E> {
        if let Some(reason) = self.issue(kind, field) {
            return Err(reason);
        }
        if self.primary.value(field) != Some(!value) {
            return Err(E::Changed);
        }
        let mut next = self.clone();
        match field {
            Field::Running => {
                next.primary.running = if value { Run::Active } else { Run::Idle };
                // systemd-oomd requires its socket. Stopping the service
                // alone never requests that the socket be stopped.
                if kind == Kind::Memory && value {
                    next.companion.running = Run::Active
                }
            }
            Field::Startup => next.primary.startup = if value { Startup::On } else { Startup::Off },
        }
        Ok(next)
    }
}

#[derive(Deserialize)]
struct File {
    #[serde(alias = "unit")]
    unit_file: String,
    state: String,
}

#[derive(Deserialize)]
struct Loaded {
    unit: String,
    load: String,
    active: String,
    sub: String,
}

pub(super) fn parse(kind: Kind, files: &str, loaded: &str) -> Result<Inventory, E> {
    let mut installed = serde_json::from_str::<Vec<File>>(files).map_err(|_| E::Unavailable)?;
    let mut current = serde_json::from_str::<Vec<Loaded>>(loaded).map_err(|_| E::Unavailable)?;
    let mut read = |name: &str| -> Result<Entry, E> {
        let startup = match installed.iter().position(|x| x.unit_file == name) {
            None => Startup::Missing,
            Some(index) => match installed.remove(index).state.as_str() {
                "disabled" => Startup::Off,
                "enabled" => Startup::On,
                "static" => Startup::Static,
                "masked" | "masked-runtime" => Startup::Masked,
                _ => Startup::Custom,
            },
        };
        let Some(index) = current.iter().position(|x| x.unit == name) else {
            return Ok(Entry {
                startup,
                running: Run::Idle,
            });
        };
        let item = current.remove(index);
        let running = match (item.load.as_str(), item.active.as_str(), item.sub.as_str()) {
            ("not-found", "inactive", "dead") if startup == Startup::Missing => Run::Idle,
            ("masked", "inactive", "dead") if startup == Startup::Masked => Run::Idle,
            ("loaded", _, _) if startup == Startup::Missing => return Err(E::Custom),
            ("loaded", "inactive", "dead") => Run::Idle,
            ("loaded", "active", "running")
                if name.ends_with(".service") || name.ends_with(".socket") =>
            {
                Run::Active
            }
            ("loaded", "active", "listening") if name.ends_with(".socket") => Run::Active,
            ("loaded", "active", "waiting") if name.ends_with(".timer") => Run::Active,
            ("loaded", "failed", _) => Run::Failed,
            ("loaded", _, _) => Run::Busy,
            _ => return Err(E::Custom),
        };
        Ok(Entry { startup, running })
    };
    let inventory = Inventory {
        primary: read(kind.unit())?,
        companion: read(kind.companion())?,
        competitor: (kind == Kind::Memory).then(|| read(OTHER)).transpose()?,
    };
    // Duplicates and unrequested names must not override our inventory.
    if !installed.is_empty() || !current.is_empty() {
        return Err(E::Custom);
    }
    Ok(inventory)
}

pub(super) async fn read(kind: Kind) -> Result<Inventory, E> {
    let mut files = vec![
        "list-unit-files",
        "--output=json",
        "--",
        kind.unit(),
        kind.companion(),
    ];
    let mut loaded = vec![
        "list-units",
        "--all",
        "--output=json",
        "--",
        kind.unit(),
        kind.companion(),
    ];
    if kind == Kind::Memory {
        files.push(OTHER);
        loaded.push(OTHER)
    }
    let (files, loaded) = tokio::join!(
        read_systemctl(false, &files, LIMIT),
        read_systemctl(false, &loaded, LIMIT)
    );
    parse(kind, &files?, &loaded?)
}
