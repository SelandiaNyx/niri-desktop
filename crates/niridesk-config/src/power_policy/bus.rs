//! Closed, non-activating system-bus queries. There is no user bus,
//! environment, fallback path, shell, unbounded pipe or arbitrary method.
//! Responses use busctl's typed JSON so a truncated or incompatible
//! response cannot be interpreted as “no controller present”.

use super::{Domain, Issue, Probe, Result, Unit, process};
use serde::{Deserialize, de::DeserializeOwned};
use std::{
    process::Command,
    time::{Duration, Instant},
};

pub(super) const TOOL: &str = "/usr/bin/busctl";
const DBUS: [&str; 3] = [
    "org.freedesktop.DBus",
    "/org/freedesktop/DBus",
    "org.freedesktop.DBus",
];
const SYSTEMD: &str = "org.freedesktop.systemd1";
const BUDGET: Duration = Duration::from_millis(1500);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply<T> {
    #[serde(rename = "type")]
    signature: String,
    data: [T; 1],
}

pub(super) fn unpack<T: DeserializeOwned>(text: &str, signature: &str) -> Result<T> {
    let reply: Reply<T> = serde_json::from_str(text).map_err(|_| Issue::Unavailable)?;
    if reply.signature != signature {
        return Err(Issue::Unavailable);
    }
    let [value] = reply.data;
    Ok(value)
}

pub(super) enum Query {
    Id,
    Owner,
    Owned(&'static str),
    Units(Domain),
}

impl Query {
    pub(super) fn command(&self) -> Command {
        let mut cmd = Command::new(TOOL);
        cmd.env_clear()
            .current_dir("/")
            .env("PATH", "/usr/bin")
            .env("LC_ALL", "C")
            .env("NO_COLOR", "1")
            .args([
                "--system",
                "--no-pager",
                "--auto-start=no",
                "--allow-interactive-authorization=no",
                "--timeout=1s",
                "--json=short",
                "call",
            ]);
        match self {
            Self::Id => cmd.args(DBUS).arg("GetId"),
            Self::Owner => cmd.args(DBUS).args(["GetNameOwner", "s", SYSTEMD]),
            Self::Owned(name) => cmd.args(DBUS).args(["NameHasOwner", "s", name]),
            Self::Units(domain) => {
                let units = domain.units();
                cmd.args([
                    SYSTEMD,
                    "/org/freedesktop/systemd1",
                    "org.freedesktop.systemd1.Manager",
                    "ListUnitsByPatterns",
                    "asas",
                    "0",
                ])
                .arg(units.len().to_string())
                .args(units)
            }
        };
        cmd
    }
}

pub(super) struct Local(Instant);

impl Local {
    pub(super) fn new() -> Self {
        Self(Instant::now())
    }

    fn read<T: DeserializeOwned>(&self, query: Query, signature: &str) -> Result<T> {
        // All calls share one budget, including child setup and reads.
        // Keep well below the READY-to-COMMIT confirmation window.
        let time = BUDGET
            .checked_sub(self.0.elapsed())
            .ok_or(Issue::Unavailable)?;
        let response =
            process::run(query.command(), 128 * 1024, time).map_err(|_| Issue::Unavailable)?;
        if !response.status.success() || response.diagnostics {
            return Err(Issue::Unavailable);
        }
        unpack(&response.text, signature)
    }
}

impl Probe for Local {
    fn id(&mut self) -> Result<String> {
        let id: String = self.read(Query::Id, "s")?;
        if id.len() != 32 || !id.bytes().all(|x| x.is_ascii_hexdigit()) {
            return Err(Issue::Unavailable);
        }
        Ok(id)
    }

    fn manager(&mut self) -> Result<String> {
        let owner: String = self.read(Query::Owner, "s")?;
        let Some(unique) = owner.strip_prefix(':') else {
            return Err(Issue::Unavailable);
        };
        if unique.len() >= 255
            || !unique.contains('.')
            || !unique.split('.').all(|s| {
                !s.is_empty()
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            })
        {
            return Err(Issue::Unavailable);
        }
        Ok(owner)
    }

    fn units(&mut self, domain: Domain) -> Result<Vec<Unit>> {
        self.read(Query::Units(domain), "a(ssssssouso)")
    }

    fn owned(&mut self, name: &'static str) -> Result<bool> {
        self.read(Query::Owned(name), "b")
    }
}
