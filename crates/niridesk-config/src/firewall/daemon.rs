//! Firewalld's running zone and its persistent object are different
//! interfaces. Address the already running, root-owned unique bus peer.
//! No query, mutation or readback may auto-start a service. Offline
//! and live previews read public XML. Manager-only reads run in the writer.

use super::{
    Action, Command, Issue, Monitor, Port, Result, Tool,
    request::{LIMIT, valid_name},
};
use serde_json::Value;

const NAME: &str = "org.fedoraproject.FirewallD1";
const PATH: &str = "/org/fedoraproject/FirewallD1";
const ZONE: &str = "org.fedoraproject.FirewallD1.zone";
const CONFIG: &str = "org.fedoraproject.FirewallD1.config";
const CONFIG_PATH: &str = "/org/fedoraproject/FirewallD1/config";
const SAVED: &str = "org.fedoraproject.FirewallD1.config.zone";

#[derive(Clone, PartialEq, Eq)]
pub struct Zone {
    pub name: String,
    pub saved: Vec<String>,
    pub live: Option<Vec<String>>,
    pub(super) owner: String,
    pub(super) revision: String,
    pub(super) context: String,
    pub(super) editable: bool,
    object: String,
    bindings: String,
}

pub(super) fn call(
    name: &str,
    path: &str,
    interface: &str,
    method: &str,
    args: &[&str],
) -> Command {
    let mut call = Command::new(
        Tool::Busctl,
        &[
            "--system",
            "--auto-start=no",
            "--allow-interactive-authorization=no",
            "--no-pager",
            "--timeout=2s",
            "--json=short",
            "call",
            name,
            path,
            interface,
            method,
        ],
    );
    call.args.extend(args.iter().map(|s| s.to_string()));
    call
}

pub(super) fn query(
    io: &mut impl Monitor,
    command: &Command,
    signatures: &[&str],
) -> Result<Value> {
    let raw = io.query(
        command.tool,
        &command.args.iter().map(String::as_str).collect::<Vec<_>>(),
    )?;
    let value: Value = serde_json::from_str(&raw).map_err(|_| Issue::Unreadable)?;
    let sig = value
        .get("type")
        .and_then(Value::as_str)
        .ok_or(Issue::Unreadable)?;
    let Some([body]) = value
        .get("data")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
    else {
        return Err(Issue::Unreadable);
    };
    if !signatures.contains(&sig) {
        return Err(Issue::Unreadable);
    }
    Ok(body.clone())
}

fn text(body: Value) -> Result<String> {
    match body {
        Value::String(value) => Ok(value),
        _ => Err(Issue::Unreadable),
    }
}

pub(super) fn owner(io: &mut impl Monitor, active: bool) -> Result<Option<String>> {
    const DBUS: &str = "org.freedesktop.DBus";
    let bus = |method, arg| call(DBUS, "/org/freedesktop/DBus", DBUS, method, &["s", arg]);
    let present = query(io, &bus("NameHasOwner", NAME), &["b"])?;
    if present.as_bool() != Some(active) {
        return Err(Issue::Conflict);
    }
    if !active {
        return Ok(None);
    }
    let name = text(query(io, &bus("GetNameOwner", NAME), &["s"])?)?;
    let unique = name
        .strip_prefix(':')
        .and_then(|n| n.split_once('.'))
        .is_some_and(|(a, b)| {
            a.parse::<u32>().is_ok() && b.parse::<u32>().is_ok() && name.len() <= 34
        });
    if !unique || query(io, &bus("GetConnectionUnixUser", &name), &["u"])?.as_u64() != Some(0) {
        return Err(Issue::Protected);
    }
    Ok(Some(name))
}

pub(super) fn validate(mut keys: Vec<String>) -> Result<Vec<String>> {
    if keys.len() > LIMIT
        || keys.iter().any(|s| {
            Port::parse(s).is_none() && !s.strip_prefix("service:").is_some_and(valid_name)
        })
    {
        return Err(Issue::Protected);
    }
    keys.sort_unstable();
    if keys.windows(2).any(|w| w[0] == w[1]) {
        return Err(Issue::Protected);
    }
    Ok(keys)
}

/// Use the sole bound zone even when the default differs. A multi-zone
/// system needs an explicit choice, never a guess based on the preferred
/// route or enumeration order. Keep only a digest of interface/source data.
fn target(io: &mut impl Monitor, id: &str) -> Result<(String, String)> {
    let active = query(
        io,
        &call(id, PATH, ZONE, "getActiveZones", &[]),
        &["a{sa{sas}}"],
    )?;
    let zones = active.as_object().ok_or(Issue::Unreadable)?;
    let name = match zones.len() {
        0 => text(query(
            io,
            &call(id, PATH, NAME, "getDefaultZone", &[]),
            &["s"],
        )?)?,
        1 => {
            let (name, bindings) = zones.iter().next().ok_or(Issue::Unreadable)?;
            let groups = bindings.as_object().ok_or(Issue::Unreadable)?;
            let mut count = 0;
            for (group, values) in groups {
                if !matches!(group.as_str(), "interfaces" | "sources") {
                    return Err(Issue::Protected);
                }
                let values = values.as_array().ok_or(Issue::Unreadable)?;
                count += values.len();
                if count > LIMIT
                    || values.iter().any(|v| {
                        v.as_str().is_none_or(|s| {
                            s.is_empty() || s.len() > 256 || s.chars().any(char::is_control)
                        })
                    })
                {
                    return Err(Issue::Unreadable);
                }
            }
            if count == 0 {
                // 2.5 exposes the unbound default as one zone with two
                // empty lists. An arbitrary empty object is not a binding.
                if groups.len() != 2
                    || !valid_name(name)
                    || text(query(
                        io,
                        &call(id, PATH, NAME, "getDefaultZone", &[]),
                        &["s"],
                    )?)? != *name
                {
                    return Err(Issue::Unreadable);
                }
                return Ok((
                    name.clone(),
                    crate::proof::content("zone-bindings", Some("{}")),
                ));
            }
            name.clone()
        }
        _ => return Err(Issue::Protected),
    };
    if !valid_name(&name) {
        return Err(Issue::Unreadable);
    }
    Ok((
        name,
        crate::proof::content("zone-bindings", Some(&active.to_string())),
    ))
}

impl Zone {
    fn bus(&self, permanent: bool, method: &str, args: &[&str]) -> Command {
        if permanent {
            call(&self.owner, &self.object, SAVED, method, args)
        } else {
            call(&self.owner, PATH, ZONE, method, args)
        }
    }

    fn rules(&self, io: &mut impl Monitor, saved: bool) -> Result<Vec<String>> {
        let args = ["s", self.name.as_str()];
        let args = if saved { &[][..] } else { &args[..] };
        let ports = query(
            io,
            &self.bus(saved, "getPorts", args),
            if saved { &["a(ss)"] } else { &["aas", "a(ss)"] },
        )?;
        let services = query(io, &self.bus(saved, "getServices", args), &["as"])?;
        let mut keys = Vec::new();
        for pair in ports.as_array().ok_or(Issue::Unreadable)? {
            let Some([Value::String(num), Value::String(proto)]) =
                pair.as_array().map(Vec::as_slice)
            else {
                return Err(Issue::Unreadable);
            };
            keys.push(format!("{num}/{proto}"));
        }
        for service in services.as_array().ok_or(Issue::Unreadable)? {
            keys.push(format!(
                "service:{}",
                service.as_str().ok_or(Issue::Unreadable)?
            ));
        }
        validate(keys)
    }

    pub(super) fn read(io: &mut impl Monitor, active: bool) -> Result<Self> {
        let owner = owner(io, active)?;
        let (name, bindings) = match owner.as_deref() {
            Some(id) => {
                let (name, bindings) = target(io, id)?;
                (Some(name), bindings)
            }
            None => (None, String::new()),
        };
        let policy = io.policy(name.as_deref())?;
        if name.as_ref().is_some_and(|name| name != &policy.name) || !valid_name(&policy.name) {
            return Err(Issue::Stale);
        }
        let zone = Self {
            name: policy.name,
            owner: owner.unwrap_or_default(),
            object: String::new(),
            bindings,
            revision: policy.revision,
            context: policy.context,
            editable: policy.editable,
            live: None,
            saved: policy.keys,
        };
        zone.verify(io)?;
        Ok(zone)
    }

    /// Only the authorized writer reaches the config and config.info
    /// methods. firewalld performs its own interactive Polkit checks even
    /// if the D-Bus client passes --allow-interactive-authorization=no.
    pub(super) fn authorize(&mut self, io: &mut impl Monitor) -> Result<()> {
        self.verify(io)?;
        let keys = if self.running() {
            self.object = text(query(
                io,
                &call(
                    &self.owner,
                    CONFIG_PATH,
                    CONFIG,
                    "getZoneByName",
                    &["s", &self.name],
                ),
                &["o"],
            )?)?;
            let number = self
                .object
                .strip_prefix("/org/fedoraproject/FirewallD1/config/zone/")
                .ok_or(Issue::Unreadable)?;
            if number.is_empty() || number.len() > 16 || !number.bytes().all(|b| b.is_ascii_digit())
            {
                return Err(Issue::Unreadable);
            }
            self.live = Some(self.rules(io, false)?);
            self.rules(io, true)?
        } else {
            if io.query(Tool::Offline, &["--get-default-zone"])?.trim() != self.name {
                return Err(Issue::Stale);
            }
            let scope = format!("--zone={}", self.name);
            let ports = io.query(Tool::Offline, &[&scope, "--list-ports"])?;
            let services = io.query(Tool::Offline, &[&scope, "--list-services"])?;
            validate(
                ports
                    .split_ascii_whitespace()
                    .map(str::to_owned)
                    .chain(
                        services
                            .split_ascii_whitespace()
                            .map(|s| format!("service:{s}")),
                    )
                    .collect(),
            )?
        };
        if keys != self.saved {
            return Err(Issue::Stale);
        }
        self.verify(io)
    }

    pub fn running(&self) -> bool {
        !self.owner.is_empty()
    }

    pub(super) fn verify(&self, io: &mut impl Monitor) -> Result<()> {
        let expected = self.running();
        if expected {
            if owner(io, true)?.as_deref() != Some(&self.owner) {
                return Err(Issue::Stale);
            }
            let (name, bindings) = target(io, &self.owner)?;
            if self.name != name || self.bindings != bindings {
                return Err(Issue::Stale);
            }
        }
        let policy = io.policy(expected.then_some(self.name.as_str()))?;
        if policy.name != self.name || policy.keys != self.saved || policy.revision != self.revision
        {
            return Err(Issue::Stale);
        }
        if owner(io, expected)?.unwrap_or_default() != self.owner {
            return Err(Issue::Stale);
        }
        Ok(())
    }
    /// A second check in the administrator guards the selected zone after
    /// the desktop compared all runtime definitions. A temporary interface
    /// or source binding must not disappear when firewalld stops.
    pub fn verify_stop(&self, io: &mut impl Monitor) -> Result<()> {
        if self.live.as_ref() != Some(&self.saved) {
            return Err(Issue::Protected);
        }
        let mut saved = serde_json::Map::new();
        let mut empty = true;
        for (key, method) in [("interfaces", "getInterfaces"), ("sources", "getSources")] {
            let rows = query(io, &self.bus(true, method, &[]), &["as"])?;
            empty &= rows.as_array().ok_or(Issue::Unreadable)?.is_empty();
            saved.insert(key.to_owned(), rows);
        }
        let expected = if empty {
            serde_json::json!({})
        } else {
            serde_json::json!({(&self.name):saved})
        };
        if crate::proof::content("zone-bindings", Some(&expected.to_string())) != self.bindings {
            return Err(Issue::Protected);
        }
        self.verify(io)
    }
    pub(super) fn stamp(&self) -> Result<String> {
        serde_json::to_string(&(
            &self.name,
            &self.owner,
            &self.object,
            &self.revision,
            &self.context,
            &self.bindings,
            &self.live,
            &self.saved,
        ))
        .map_err(|_| Issue::Unreadable)
    }

    pub(super) fn edit(&mut self, action: &Action) -> Result<Command> {
        let Action::Zone {
            zone,
            permanent,
            add,
            key,
        } = action
        else {
            return Err(Issue::Invalid);
        };
        if &self.name != zone {
            return Err(Issue::Stale);
        }
        if self.running() && (self.object.is_empty() || self.live.is_none()) || !self.editable {
            return Err(Issue::Protected);
        }
        let keys = if *permanent {
            &mut self.saved
        } else {
            self.live.as_mut().ok_or(Issue::Stale)?
        };
        let port = Port::parse(key);
        if let Some(port) = port
            && keys
                .iter()
                // Adjacent ports may be merged into an existing range.
                // Match the desktop review even for a direct helper call.
                .any(|k| {
                    k != key
                        && Port::parse(k).is_some_and(|other| {
                            port.protocol == other.protocol
                                && port.first <= other.last.saturating_add(1)
                                && other.first <= port.last.saturating_add(1)
                        })
                })
        {
            return Err(Issue::Protected);
        }
        match (keys.binary_search(key), *add) {
            (Ok(i), false) => {
                keys.remove(i);
            }
            (Err(i), true) if keys.len() < LIMIT => keys.insert(i, key.clone()),
            _ => return Err(Issue::Stale),
        }
        let verb = if *add { "add" } else { "remove" };
        let (what, target) = match key.strip_prefix("service:") {
            Some(name) if valid_name(name) => ("service", name),
            _ if port.is_some() => ("port", key.as_str()),
            _ => return Err(Issue::Invalid),
        };
        if self.live.is_none() {
            return Ok(Command::new(
                Tool::Offline,
                &[
                    &format!("--zone={zone}"),
                    &format!("--{verb}-{what}={target}"),
                ],
            ));
        }
        let method = match (what, *add) {
            ("service", true) => "addService",
            ("service", false) => "removeService",
            (_, true) => "addPort",
            (_, false) => "removePort",
        };
        let mut fields = Vec::new();
        if !permanent {
            fields.push(zone.as_str())
        }
        if let Some(port) = port {
            let (numbers, _) = key.split_once('/').ok_or(Issue::Invalid)?;
            fields.extend([numbers, port.protocol]);
        } else {
            fields.push(target)
        }
        let mut signature = "s".repeat(fields.len());
        if *add && !permanent {
            signature.push('i');
            fields.push("0");
        }
        fields.insert(0, &signature);
        Ok(self.bus(*permanent, method, &fields))
    }
}
