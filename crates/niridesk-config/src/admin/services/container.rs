//! Privileged workload check before the final unit revalidation. The
//! service lock and replay token are already held. Fixed local read tools
//! only. Never follow a user's bus, Docker context, desktop or engine.

use super::{process, stale};
use niridesk_config::services::{
    Request,
    container::{self, Endpoint, Kind, Monitor, Reason, Result},
};
use std::{
    io,
    process::Command,
    time::{Duration, Instant},
};

struct Local(Instant);

impl Monitor for Local {
    fn query(&mut self, endpoint: Endpoint, args: &[&str]) -> Result<String> {
        if endpoint == Endpoint::User || !endpoint.trusted() {
            return Err(Reason::Unavailable);
        }
        let mut cmd = Command::new(endpoint.path());
        cmd.env_clear()
            .current_dir("/")
            .env("PATH", "/usr/bin")
            .env("LC_ALL", "C")
            .env("NO_COLOR", "1");
        if endpoint == Endpoint::System {
            cmd.args(["--system", "--no-ask-password", "--no-pager", "--full"]);
        }
        let seconds = self
            .0
            .checked_duration_since(Instant::now())
            .ok_or(Reason::Unavailable)?;
        cmd.args(args);
        let limit = if endpoint == Endpoint::System {
            512 * 1024
        } else {
            32 * 1024
        };
        let output = process::run(cmd, limit, seconds.min(Duration::from_secs(2)))
            .map_err(|_| Reason::Unavailable)?;
        if !output.status.success() || output.diagnostics {
            return Err(Reason::Unavailable);
        }
        Ok(output.text.to_string())
    }
    fn docker_idle(&mut self, pid: u32) -> Result<String> {
        container::docker_idle(pid)
    }
}

pub(super) fn check_service(request: &Request) -> io::Result<()> {
    let kind = Kind::from_target(request.target()).ok_or_else(stale)?;
    let revision = request.container_revision().ok_or_else(stale)?;
    if !kind.permitted(request.action()) || request.timer().is_some() {
        return Err(stale());
    }
    let mut local = Local(Instant::now() + Duration::from_secs(6));
    let actual = container::read(&mut local, kind, false)
        .and_then(|status| container::review(&mut local, &status, request.action()))
        .map_err(guard_error)?;
    if actual != revision {
        return Err(stale());
    }
    Ok(())
}

fn guard_error(reason: Reason) -> io::Error {
    // A veto comes before dispatch. Do not report it as a lost receipt
    // or let clients infer a possible write when no job was enqueued.
    match reason {
        Reason::Changed | Reason::Missing | Reason::Busy => stale(),
        _ => io::ErrorKind::Unsupported.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn active_or_inconclusive_workloads_veto_dispatch_without_reporting_a_write() {
        for reason in [
            Reason::Workload,
            Reason::UnknownWorkload,
            Reason::Socket,
            Reason::Alternative,
        ] {
            assert_eq!(guard_error(reason).kind(), io::ErrorKind::Unsupported)
        }
        assert_eq!(
            guard_error(Reason::Changed).kind(),
            io::ErrorKind::AlreadyExists
        );
    }
}
