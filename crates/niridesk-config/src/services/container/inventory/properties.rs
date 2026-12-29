//! Decode passive systemd properties. The environment, process command
//! lines and socket peer contents are never requested. Compare exact sets
//! of dependencies, and reject implicit stop edges or network listeners.

use super::{Activity, Kind, Phase, Reason, Result, Startup};
use crate::proof;
use std::collections::BTreeMap;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Record {
    pub state: Activity,
    pub vendor: bool,
    pub pid: Option<u32>,
    pub coupled: bool,
    pub private_socket: bool,
    pub uses_socket: bool,
    pub configured: bool,
    pub fingerprint: String,
}

type Fields<'a> = BTreeMap<&'a str, &'a str>;

fn socket(fields: &Fields<'_>, name: &str) -> bool {
    let get = |key| fields.get(key).copied();
    if !matches!(get("SocketUser"), Some("" | "root" | "0"))
        || get("Accept") != Some("no")
        || !matches!(get("SocketMode"), Some("0600" | "0660"))
    {
        return false;
    }
    let root = matches!(get("SocketGroup"), Some("" | "root" | "0"));
    match name {
        "docker.socket" => {
            (root || get("SocketGroup") == Some("docker"))
                && get("Listen") == Some("/run/docker.sock (Stream)")
        }
        "podman.socket" => {
            root && get("Listen") == Some("/run/podman/podman.sock (Stream)")
                && get("DirectoryMode") == Some("0700")
        }
        _ => false,
    }
}

fn coupled(fields: &Fields<'_>, kind: Kind) -> Result<bool> {
    let members = |key: &str| {
        fields
            .get(key)
            .copied()
            .map(str::split_ascii_whitespace)
            .ok_or(Reason::Unavailable)
    };
    for key in ["BoundBy", "RequiredBy", "ConsistsOf", "PropagatesStopTo"] {
        // A dormant podman.service can depend on its socket; starting
        // or stopping a container behind a user's back is never allowed.
        if members(key)?.any(|name| kind != Kind::Podman || name != "podman.service") {
            return Ok(true);
        }
    }
    if members("Conflicts")?.any(|name| {
        name != "shutdown.target" && !(kind == Kind::Libvirt && name == "xendomains.service")
    }) {
        return Ok(true);
    }
    if members("Triggers")?.any(|name| kind != Kind::Podman || name != "podman.service") {
        return Ok(true);
    }
    if members("TriggeredBy")?.any(|name| !kind.dependency(name) || !name.ends_with(".socket")) {
        return Ok(true);
    }
    for key in ["Requires", "Wants"] {
        if members(key)?.any(|name| {
            !kind.dependency(name)
                && !matches!(
                    name,
                    "sysinit.target"
                        | "basic.target"
                        | "network-online.target"
                        | "network.target"
                        | "sockets.target"
                        | "system.slice"
                        | "-.mount"
                        | "systemd-machined.service"
                        | "dbus.socket"
                        | "dbus.service"
                        | "network-pre.target"
                        | "local-fs.target"
                        | "tmp.mount"
                        | "paths.target"
                        | "user.slice"
                )
        }) {
            return Ok(true);
        }
    }
    Ok(false)
}

impl Record {
    pub(super) fn parse(kind: Kind, name: &str, user: bool, raw: &str) -> Result<Self> {
        let mut fields = Fields::new();
        for line in raw.lines() {
            let (key, value) = line.split_once('=').ok_or(Reason::Unavailable)?;
            if line.len() > 16 * 1024
                || value.chars().any(char::is_control)
                || fields.insert(key, value).is_some()
            {
                return Err(Reason::Unavailable);
            }
        }
        let get = |key| fields.get(key).copied().ok_or(Reason::Unavailable);
        let active = get("ActiveState")?;
        let job = get("Job")?;
        let enable = get("UnitFileState")?;
        if get("LoadState")? == "not-found" {
            if active != "inactive" || !enable.is_empty() || !job.is_empty() {
                return Err(Reason::Unavailable);
            }
            return Ok(Self {
                state: Activity {
                    phase: Phase::Missing,
                    startup: Startup::Fixed,
                },
                vendor: false,
                pid: None,
                coupled: false,
                private_socket: false,
                uses_socket: false,
                configured: false,
                fingerprint: "missing".into(),
            });
        }
        let phase = match (active, get("SubState")?, job) {
            ("active", "running" | "listening", "") => Phase::Running,
            ("inactive", "dead", "") => Phase::Stopped,
            _ => Phase::Busy,
        };
        let startup = match enable {
            "enabled" => Startup::On,
            "disabled" => Startup::Off,
            _ => Startup::Fixed,
        };
        // A user may have linked a custom unit or enabled it only for
        // this boot. It is a competing selection even when currently idle.
        let configured = !matches!(
            enable,
            "disabled" | "static" | "masked" | "masked-runtime" | "indirect"
        );
        let pid = fields
            .get("MainPID")
            .and_then(|p| p.parse::<u32>().ok())
            .filter(|pid| *pid > 1);
        if phase == Phase::Running {
            let id = get("InvocationID")?;
            if id.len() != 32
                || !id.bytes().all(|b| b.is_ascii_hexdigit())
                || id.bytes().all(|b| b == b'0')
                || (name.ends_with(".service") && pid.is_none())
            {
                return Err(Reason::Unavailable);
            }
        }
        get("StateChangeTimestampMonotonic")?
            .parse::<u64>()
            .map_err(|_| Reason::Unavailable)?;
        let vendor = !user
            && get("LoadState")? == "loaded"
            && get("FragmentPath")? == format!("/usr/lib/systemd/system/{name}")
            && get("DropInPaths")?.is_empty()
            && get("Transient")? == "no"
            && get("NeedDaemonReload")? == "no";
        let related = name == kind.unit() && !user && coupled(&fields, kind)?;
        let private_socket = socket(&fields, name);
        let uses_socket = ["Requires", "Wants", "TriggeredBy"].iter().any(|key| {
            fields.get(key).is_some_and(|v| {
                v.split_ascii_whitespace()
                    .any(|name| name == "docker.socket")
            })
        });
        let mut evidence = String::new();
        for (key, value) in fields {
            evidence.push_str(key);
            evidence.push('=');
            if matches!(
                key,
                "Requires"
                    | "Wants"
                    | "Triggers"
                    | "TriggeredBy"
                    | "BoundBy"
                    | "RequiredBy"
                    | "ConsistsOf"
                    | "PropagatesStopTo"
                    | "Conflicts"
            ) {
                let mut members = value.split_ascii_whitespace().collect::<Vec<_>>();
                members.sort_unstable();
                evidence.push_str(&members.join(" "));
            } else {
                evidence.push_str(value)
            }
            evidence.push('\n');
        }
        Ok(Self {
            state: Activity { phase, startup },
            vendor,
            pid,
            coupled: related,
            uses_socket,
            configured,
            private_socket,
            fingerprint: proof::content("container-unit", Some(&evidence)),
        })
    }
}
