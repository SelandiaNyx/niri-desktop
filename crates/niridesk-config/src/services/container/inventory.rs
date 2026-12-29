//! Passive, bounded discovery through systemd show. No Docker/Podman API,
//! libvirt connection, Android manager call or session creation is allowed
//! here. Unsupported records affect their own engine rather than all tiles.

mod properties;
use super::{Action, Endpoint, Kind, Monitor, Reason, Result};
use crate::proof;
use properties::Record;
use std::collections::BTreeMap;

pub const SHOW: &str = concat!(
    "--property=Id,LoadState,ActiveState,SubState,UnitFileState,Job,MainPID,",
    "InvocationID,StateChangeTimestampMonotonic,FragmentPath,DropInPaths,Transient,",
    "NeedDaemonReload,Triggers,TriggeredBy,Requires,Wants,BoundBy,RequiredBy,",
    "ConsistsOf,PropagatesStopTo,Conflicts,Listen,SocketMode,DirectoryMode,",
    "SocketUser,SocketGroup,Accept"
);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Missing,
    Running,
    Stopped,
    Busy,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Startup {
    On,
    Off,
    Fixed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Activity {
    pub phase: Phase,
    pub startup: Startup,
}

impl Activity {
    pub fn available(self) -> bool {
        self.phase != Phase::Missing
    }
    pub fn engaged(self) -> bool {
        matches!(self.phase, Phase::Running | Phase::Busy) || self.startup == Startup::On
    }
}

/// Immutable records for exactly one engine and manager. No executable,
/// environment value, command line, container name or guest data survives.
#[derive(Clone, PartialEq, Eq)]
pub struct Inventory {
    kind: Kind,
    user: bool,
    records: BTreeMap<String, Record>,
    revision: String,
}

impl Inventory {
    pub fn kind(&self) -> Kind {
        self.kind
    }
    pub fn user(&self) -> bool {
        self.user
    }
    pub fn revision(&self) -> &str {
        &self.revision
    }
    fn primary(&self) -> &Record {
        // parse() accepts a complete set, including an explicit not-found
        // record. There is no synthesized inactive state.
        &self.records[if self.kind == Kind::Waydroid && self.user {
            "waydroid-session.service"
        } else {
            self.kind.unit()
        }]
    }
    pub fn main(&self) -> Activity {
        self.primary().state
    }
    pub fn local(&self) -> bool {
        self.primary().vendor
    }
    pub(super) fn pid(&self) -> Result<u32> {
        self.primary().pid.ok_or(Reason::UnknownWorkload)
    }
    pub fn alternative(&self) -> bool {
        self.records.iter().any(|(name, item)| {
            (item.state.engaged() || item.configured)
                && (self.user
                    || self.kind == Kind::Libvirt
                        && (name.starts_with("virt")
                            && !name.starts_with("virtlogd")
                            && !name.starts_with("virtlockd")
                            || matches!(
                                name.as_str(),
                                "libvirtd-tcp.socket"
                                    | "libvirtd-tls.socket"
                                    | "xendomains.service"
                            )))
        })
    }
    pub fn socket_active(&self) -> bool {
        self.records
            .iter()
            .any(|(name, item)| name.ends_with(".socket") && item.state.phase == Phase::Running)
    }
    pub fn companion_active(&self) -> bool {
        self.records
            .iter()
            .any(|(name, item)| name != self.kind.unit() && item.state.phase == Phase::Running)
    }

    /// Only a system vendor unit can be changed. Startup is a link
    /// operation. It never stops a daemon, session or workload.
    pub fn permits(&self, action: Action) -> Result<()> {
        if self.user || action == Action::Restart {
            return Err(Reason::Invalid);
        }
        let view = self.primary();
        match view.state.phase {
            Phase::Missing => return Err(Reason::Missing),
            Phase::Busy => return Err(Reason::Busy),
            _ => {}
        }
        if !view.vendor || view.state.startup == Startup::Fixed {
            return Err(Reason::External);
        }
        if !self.kind.permitted(action) {
            return Err(Reason::UnknownWorkload);
        }
        if action.permanent() {
            if (action == Action::Enable) == (view.state.startup == Startup::On) {
                return Err(Reason::Changed);
            }
        } else if (action == Action::Start) == (view.state.phase == Phase::Running) {
            return Err(Reason::Changed);
        }
        if action == Action::Disable {
            return Ok(());
        }
        if self.alternative() {
            return Err(Reason::Alternative);
        }
        if view.coupled {
            return Err(Reason::Dependent);
        }
        for (name, related) in &self.records {
            if name == self.kind.unit() {
                continue;
            }
            if related.state.phase == Phase::Busy {
                return Err(Reason::Busy);
            }
            if related.state.available() && self.kind.dependency(name) && !related.vendor {
                return Err(Reason::External);
            }
        }
        self.scope(action)
    }

    fn scope(&self, action: Action) -> Result<()> {
        let stopping = action == Action::Stop;
        let check_socket = |unit: &str| {
            let endpoint = self.records.get(unit).ok_or(Reason::Unavailable)?;
            if !endpoint.vendor || !endpoint.private_socket {
                return Err(Reason::Socket);
            }
            Ok(())
        };
        match self.kind {
            Kind::Docker => {
                let socket = &self.records["docker.socket"];
                if stopping && socket.state.phase == Phase::Running {
                    return Err(Reason::Socket);
                }
                if self.primary().uses_socket && !stopping {
                    check_socket("docker.socket")?
                }
                if !stopping
                    && self.records["containerd.service"].state.available()
                    && !self.records["containerd.service"].vendor
                {
                    return Err(Reason::External);
                }
            }
            Kind::Podman => {
                check_socket("podman.socket")?;
                let api = &self.records["podman.service"];
                if api.state.phase == Phase::Running {
                    return Err(Reason::Workload);
                }
                if api.state.phase != Phase::Stopped || !api.vendor {
                    return Err(Reason::External);
                }
            }
            Kind::Libvirt => {
                // Do not turn an existing modular installation into the
                // legacy combined daemon, or interrupt the Xen guest stack.
                if self.records["libvirt-guests.service"].state.engaged() {
                    return Err(Reason::Dependent);
                }
            }
            Kind::Waydroid => {}
        }
        Ok(())
    }
}

fn report(reader: &mut impl Monitor, user: bool, names: &[String]) -> Result<String> {
    let mut args = vec!["show", "--all", SHOW, "--"];
    args.extend(names.iter().map(String::as_str));
    let output = reader.query(
        if user {
            Endpoint::User
        } else {
            Endpoint::System
        },
        &args,
    )?;
    if output.is_empty() || output.len() > 512 * 1024 {
        return Err(Reason::Unavailable);
    }
    Ok(output)
}

fn parse(kind: Kind, user: bool, raw: &str) -> Result<Inventory> {
    let names = kind.members(user);
    let mut records = BTreeMap::new();
    for block in raw.trim_end_matches('\n').split("\n\n") {
        let Some(name) = block.lines().find_map(|line| line.strip_prefix("Id=")) else {
            continue;
        };
        if !names.iter().any(|unit| unit == name) {
            continue;
        }
        let item = Record::parse(kind, name, user, block)?;
        if records.insert(name.to_owned(), item).is_some() {
            return Err(Reason::Unavailable);
        }
    }
    if records.len() != names.len() {
        return Err(Reason::Unavailable);
    }
    let tokens = records
        .iter()
        .map(|(name, item)| format!("{name}={}", item.fingerprint))
        .collect::<Vec<_>>();
    let revision = proof::content(
        if user {
            "container-user"
        } else {
            "container-system"
        },
        Some(&tokens.join("\n")),
    );
    Ok(Inventory {
        kind,
        user,
        records,
        revision,
    })
}

pub fn read(reader: &mut impl Monitor, kind: Kind, user: bool) -> Result<Inventory> {
    let output = report(reader, user, &kind.members(user))?;
    parse(kind, user, &output)
}

/// Two bounded manager reads per card (one per scope), including absent
/// units. All subsequent checks query the chosen engine only.
pub fn list(reader: &mut impl Monitor, user: bool) -> [Result<Inventory>; 4] {
    let names = Kind::ALL
        .into_iter()
        .flat_map(|kind| kind.members(user))
        .collect::<Vec<_>>();
    let raw = report(reader, user, &names);
    Kind::ALL.map(|kind| {
        raw.as_deref()
            .map_err(|_| Reason::Unavailable)
            .and_then(|s| parse(kind, user, s))
    })
}
