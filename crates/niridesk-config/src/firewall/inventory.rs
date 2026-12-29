//! Scope a write to the reviewed manager, its activation epoch and both
//! rule sets. The desktop retains only an opaque content version alongside
//! the displayed rules. Only the privileged verifier reads UFW's live report.

use super::{
    Action, Backend, Issue, Managers, Monitor, Request, Result, Tool, daemon, guard_remote,
    managers, ufw,
};
use crate::proof;

#[derive(Clone, PartialEq, Eq)]
pub enum Rules {
    Ufw(ufw::Ufw),
    Firewalld(daemon::Zone),
}

#[derive(Clone, PartialEq, Eq)]
pub struct Inspection {
    pub managers: Managers,
    pub rules: Rules,
    pub revision: String,
    /// Versions independent of the unit epoch. A startup change must leave
    /// the entire inventory intact, and activation must preserve saved rules.
    pub policy_version: String,
    pub saved_version: String,
    pub supported: bool,
}

pub struct Command {
    pub(super) tool: Tool,
    pub(super) args: Vec<String>,
}

impl Command {
    pub(super) fn new(tool: Tool, args: &[&str]) -> Self {
        Self {
            tool,
            args: args.iter().map(|s| s.to_string()).collect(),
        }
    }
    pub fn tool(&self) -> Tool {
        self.tool
    }
    pub fn arguments(&self) -> &[String] {
        &self.args
    }
}

/// A service may be stopped even while UFW's actual chains are enabled.
/// Check the competing implementation without ever starting a manager.
pub fn verify_daemon(io: &mut impl Monitor, status: &Managers, privileged: bool) -> Result<()> {
    if status.conflict {
        return Err(Issue::Conflict);
    }
    let active = status.backend == Some(Backend::Firewalld) && status.unit.running;
    daemon::owner(io, active)?;
    if status.backend == Some(Backend::Firewalld)
        && io.installed(Tool::Ufw)
        && (ufw::setting(&io.read(super::File::Config)?, "ENABLED")?
            || privileged && io.query(Tool::Ufw, &["status"])?.trim() != "Status: inactive")
    {
        return Err(Issue::Conflict);
    }
    Ok(())
}

impl Inspection {
    pub fn read(io: &mut impl Monitor, status: Managers) -> Result<Self> {
        if status.conflict {
            return Err(Issue::Conflict);
        }
        let (rules, evidence, supported) = match status.backend.ok_or(Issue::Unreadable)? {
            Backend::Ufw => {
                let (view, stamp, safe) = ufw::Ufw::read(io)?;
                (Rules::Ufw(view), stamp, safe)
            }
            Backend::Firewalld => {
                let zone = daemon::Zone::read(io, status.unit.running)?;
                let stamp = zone.stamp()?;
                let supported = zone.editable && (zone.running() || io.installed(Tool::Offline));
                (Rules::Firewalld(zone), stamp, supported)
            }
        };
        if managers(io)? != status {
            return Err(Issue::Stale);
        }
        let revision = proof::content(&status.revision, Some(&evidence));
        let policy_version = proof::content("firewall-policy", Some(&evidence));
        let saved = match &rules {
            Rules::Ufw(view) => serde_json::to_string(&(&view.ipv4, &view.ipv6)),
            Rules::Firewalld(zone) => serde_json::to_string(&(&zone.name, &zone.saved)),
        }
        .map_err(|_| Issue::Unreadable)?;
        let saved_version = proof::content("firewall-saved", Some(&saved));
        Ok(Self {
            managers: status,
            rules,
            revision,
            policy_version,
            saved_version,
            supported,
        })
    }

    pub fn verify_runtime(&mut self, io: &mut impl Monitor) -> Result<()> {
        verify_daemon(io, &self.managers, true)?;
        match &mut self.rules {
            Rules::Ufw(ufw) => ufw.check_runtime(&io.query(Tool::Ufw, &["status", "numbered"])?),
            Rules::Firewalld(zone) => zone.authorize(io),
        }
    }

    pub fn action(&self, action: &Action) -> Result<(Command, Rules)> {
        if self.managers.backend != Some(action.backend()) || self.managers.conflict {
            return Err(Issue::Conflict);
        }
        if !self.supported {
            return Err(Issue::Protected);
        }
        let mut expected = self.rules.clone();
        let command = match &mut expected {
            Rules::Ufw(ufw) => ufw.edit(action)?,
            Rules::Firewalld(zone) => zone.edit(action)?,
        };
        Ok((command, expected))
    }
}

/// Only the privileged writer sees a transient inventory. Removing a
/// temporary opening requires a private proof from the original addition.
/// No user-supplied hash on its own can authorize deletion of an existing
/// runtime rule, even if the port is guessed correctly.
pub struct Verified {
    pub command: Command,
    pub expected: Rules,
    pub manager: Managers,
    pub runtime: Option<RuntimeProof>,
}
pub enum RuntimeProof {
    Save(String),
    Consume(String),
}

fn live_proof(
    receipt: &str,
    actor: u32,
    key: &str,
    revision: &str,
    rules: &Rules,
) -> Result<String> {
    let Rules::Firewalld(zone) = rules else {
        return Err(Issue::Invalid);
    };
    if zone.live.is_none() {
        return Err(Issue::Protected);
    }
    let evidence = serde_json::to_string(&(actor, key, revision, zone.stamp()?))
        .map_err(|_| Issue::Invalid)?;
    Ok(proof::content(receipt, Some(&evidence)))
}

impl Request {
    /// Called under the same private administrator lock as systemd jobs.
    /// Compare public evidence on both sides of authorization. Hidden
    /// live settings are checked twice here, never guessed by the client.
    pub fn verify(&self, io: &mut impl Monitor) -> Result<Verified> {
        let state = managers(io)?;
        let mut view = Inspection::read(io, state)?;
        let live_remove = matches!(
            self.action,
            Action::Zone {
                permanent: false,
                add: false,
                ..
            }
        );
        if (!live_remove && view.revision != self.version) || !self.timely(Self::tick()) {
            return Err(Issue::Stale);
        }
        view.verify_runtime(io)?;
        let (command, expected) = view.action(&self.action)?;
        let runtime = if let Action::Zone {
            permanent: false,
            add,
            key,
            ..
        } = &self.action
        {
            if super::Port::parse(key).is_none() {
                return Err(Issue::Protected);
            }
            Some(if *add {
                RuntimeProof::Save(live_proof(
                    &self.receipt(),
                    self.actor(),
                    key,
                    &view.revision,
                    &expected,
                )?)
            } else {
                RuntimeProof::Consume(live_proof(
                    &self.version,
                    self.actor(),
                    key,
                    &view.revision,
                    &view.rules,
                )?)
            })
        } else {
            None
        };
        guard_remote(io, false)?;
        let mut latest = Inspection::read(io, view.managers.clone())?;
        latest.verify_runtime(io)?;
        if view != latest {
            return Err(Issue::Stale);
        }
        Ok(Verified {
            command,
            expected,
            manager: view.managers,
            runtime,
        })
    }

    pub fn verify_result(
        &self,
        io: &mut impl Monitor,
        expected: &Rules,
        status: &Managers,
    ) -> Result<()> {
        let mut latest = Inspection::read(io, status.clone())?;
        latest.verify_runtime(io)?;
        if !latest.supported || status.backend != Some(self.action.backend()) {
            return Err(Issue::Unverified);
        }
        if let (
            Action::Zone {
                permanent: true, ..
            },
            Rules::Firewalld(actual),
            Rules::Firewalld(before),
        ) = (&self.action, &mut latest.rules, expected)
        {
            // A successful save may create an override or replace the XML
            // inode. Every other field (including all unedited XML elements,
            // bindings, live rules and the pinned bus peer) must still match.
            actual.revision.clone_from(&before.revision);
        }
        if &latest.rules != expected {
            return Err(Issue::Unverified);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn runtime_receipt_cannot_be_bound_to_a_different_kind() {
        let not_live = Rules::Ufw(ufw::Ufw {
            enabled: true,
            ipv4: vec![],
            ipv6: None,
            issue: None,
        });
        assert_eq!(
            live_proof("receipt", 1001, "80/tcp", "version", &not_live),
            Err(Issue::Invalid)
        );
    }
}
