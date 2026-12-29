//! One firewall action per authorization. Share the service replay lock
//! and bounded subprocess runner, but accept neither utility names nor raw
//! arguments. Only the helper may obtain UFW's privileged runtime report.

use super::{process, reserve, stale, state_directory};
use crate::channel;
use niridesk_config::{
    firewall::{self, Backend, Command, File, Issue, Monitor, Request, Result, Tool},
    proof::Operation,
    services,
};
use niridesk_fs::transaction::Directory;
use std::{
    io::{self, ErrorKind},
    time::{Duration, Instant},
};

#[cfg(test)]
mod tests;

struct Local {
    actor: u32,
    deadline: Instant,
}

impl Local {
    fn new(actor: u32, seconds: u64) -> Self {
        Self {
            actor,
            deadline: Instant::now() + Duration::from_secs(seconds),
        }
    }

    fn execute(&self, tool: Tool, args: &[&str], write: bool) -> Result<String> {
        if !tool.trusted() {
            return Err(Issue::Protected);
        }
        let mut cmd = std::process::Command::new(tool.path());
        cmd.env_clear()
            .current_dir("/")
            .env("PATH", "/usr/bin")
            .env("LC_ALL", "C")
            .env("NO_COLOR", "1")
            .env("PYTHONNOUSERSITE", "1")
            .args(args);
        let budget = self
            .deadline
            .checked_duration_since(Instant::now())
            .ok_or(Issue::Unreadable)?;
        let max = Duration::from_secs(if write { 10 } else { 3 });
        let output = process::run(cmd, 256 * 1024, budget.min(max)).map_err(|_| Issue::Failed)?;
        if !output.status.success() || output.diagnostics {
            return Err(Issue::Failed);
        }
        Ok(output.text.to_string())
    }
}

impl Monitor for Local {
    fn actor(&self) -> u32 {
        self.actor
    }
    fn installed(&self, tool: Tool) -> bool {
        tool.trusted()
    }
    fn policy(&self, active: Option<&str>) -> firewall::Result<firewall::SavedPolicy> {
        firewall::SavedPolicy::system(active)
    }
    fn read(&mut self, file: File) -> Result<String> {
        file.load()
    }
    fn query(&mut self, tool: Tool, args: &[&str]) -> Result<String> {
        self.execute(tool, args, false)
    }
}

trait Control: Monitor {
    fn change(&mut self, command: &Command) -> Result<()>;
}

impl Control for Local {
    fn change(&mut self, command: &Command) -> Result<()> {
        if !matches!(command.tool(), Tool::Busctl | Tool::Offline | Tool::Ufw) {
            return Err(Issue::Invalid);
        }
        let args = command
            .arguments()
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>();
        self.execute(command.tool(), &args, true).map(|_| ())
    }
}

pub(super) fn check_service(request: &services::Request) -> io::Result<()> {
    let target = request.target();
    if !services::firewall_target(target, request.action()) || request.timer().is_some() {
        return Err(stale());
    }
    let mut local = Local::new(request.actor(), 15);
    let revision = request.firewall_revision().ok_or_else(stale)?;
    verify_service_policy(
        &mut local,
        &target.unit,
        revision,
        request.action() == services::SystemdUnitAction::Stop,
    )
    .map_err(|error| match error {
        Issue::Protected | Issue::RemoteAccess | Issue::Conflict => {
            io::Error::from(ErrorKind::Unsupported)
        }
        _ => stale(),
    })?;
    if !request.timely(services::Request::tick()) {
        return Err(stale());
    }
    Ok(())
}

fn verify_service_policy(
    local: &mut impl Monitor,
    unit: &str,
    revision: &str,
    stop: bool,
) -> Result<()> {
    let state = firewall::managers(local)?;
    if state.backend.map(Backend::unit) != Some(unit) {
        return Err(Issue::Conflict);
    }
    firewall::guard_remote(local, false)?;
    let mut view = firewall::Inspection::read(local, state)?;
    if !view.supported || view.revision != revision {
        return Err(Issue::Stale);
    }
    view.verify_runtime(local)?;
    if stop {
        let firewall::Rules::Firewalld(zone) = &view.rules else {
            return Err(Issue::Protected);
        };
        zone.audit_stop(local)?;
        firewall::guard_remote(local, false)?;
        if firewall::managers(local)? != view.managers {
            return Err(Issue::Stale);
        }
    }
    Ok(())
}

pub(in super::super) fn apply(args: &[String], actor: u32) -> io::Result<()> {
    let request = Request::parse(args).ok_or(ErrorKind::InvalidInput)?;
    if request.actor() != actor {
        return Err(ErrorKind::PermissionDenied.into());
    }
    if !request.timely(Request::tick()) {
        return Err(stale());
    }
    if channel::receive_parts(Operation::Undo, 0)?.is_some() {
        return Err(ErrorKind::InvalidData.into());
    }
    let result = commit(&state_directory()?, &request, &mut Local::new(actor, 25))?;
    channel::confirm(&result).map_err(|_| io::Error::other("firewall receipt lost"))
}

fn commit(state: &Directory, request: &Request, control: &mut impl Control) -> io::Result<String> {
    if request.actor() != control.actor() || !request.timely(Request::tick()) {
        return Err(stale());
    }
    state.require_private()?;
    let lock = state.lock()?;
    let token = request.receipt();
    reserve(state, &lock, &token)?;
    let firewall::Verified {
        command,
        expected,
        manager,
        runtime,
    } = request.verify(control).map_err(|_| stale())?;
    let slot = format!("firewall-live-{}", request.actor());
    let previous = if runtime.is_some() {
        state.read(slot.as_ref(), 64)?
    } else {
        None
    };
    if let Some(firewall::RuntimeProof::Consume(required)) = &runtime {
        if previous
            .as_ref()
            .is_none_or(|entry| entry.data != required.as_bytes())
        {
            return Err(stale());
        }
        // Consume before dispatch. An uncertain write must not leave a
        // reusable permit that could later remove a different user's rule.
        lock.replace(slot.as_ref(), 64, previous.as_ref(), None, |_| Ok(()))?;
    }
    state.verify()?;
    if !request.timely(Request::tick()) {
        return Err(stale());
    }
    // After dispatch even a nonzero exit may have made a partial change.
    // Read the original manager and rule scopes again. No automatic rollback.
    let sent = control.change(&command);
    let observed = request.verify_result(control, &expected, &manager);
    if sent.is_err() || observed.is_err() {
        return Err(io::Error::other("firewall outcome uncertain"));
    }
    if let Some(firewall::RuntimeProof::Save(proof)) = runtime {
        lock.replace(
            slot.as_ref(),
            64,
            previous.as_ref(),
            Some((proof.as_bytes(), 0o600)),
            |_| Ok(()),
        )?;
    }
    Ok(token)
}
