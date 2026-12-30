//! Explicit per-container CPU review. No new inventory, log read or engine
//! connection. The local receipt binds the approved engine route, inspected
//! incarnation and complete kernel view. No process or path input from UI.

mod apply;

use super::{ContainerAction, ContainerTarget, LocalRuntime};
use crate::{
    fs_safe::effective_uid,
    hardware_control::journal::{Kind, Session},
    polkit,
};
pub use niridesk_config::container_cpu::{Limit, Quota, Reading};
use niridesk_config::{
    container_cpu::{self as kernel, Engine, Key},
    proof::{self, Operation},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Issue {
    Unsupported,
    Denied,
    Changed,
    NoHelper,
    NoSession,
    Invalid,
    Cancelled,
    Unconfirmed,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Choice {
    Set(Limit),
    Undo,
}

#[derive(Clone)]
struct Grant {
    session: Session,
    prior: Option<(String, Limit)>,
}

#[derive(Clone)]
pub struct Review {
    target: ContainerTarget,
    before: Reading,
    grant: Result<Grant, Issue>,
}

fn observe(target: &ContainerTarget) -> Result<Reading, Issue> {
    if !target.permits(ContainerAction::Stop) {
        return Err(Issue::Denied);
    }
    let origin = target.origin.ok_or(Issue::Unsupported)?;
    if effective_uid() == 0 {
        return Err(Issue::Denied);
    }
    if !target.source.still_local() {
        return Err(Issue::Changed);
    }
    let engine = match target.scope() {
        LocalRuntime::DockerSystem => Engine::SystemDocker,
        LocalRuntime::DockerUser => Engine::UserDocker(effective_uid()),
        LocalRuntime::PodmanUser => Engine::UserPodman(effective_uid()),
    };
    let key =
        Key::new(engine, &target.instance.id, target.instance.pid).ok_or(Issue::Unsupported)?;
    let reading = kernel::observe(&key).map_err(|e| match e.kind() {
        std::io::ErrorKind::PermissionDenied => Issue::Denied,
        std::io::ErrorKind::AlreadyExists | std::io::ErrorKind::NotFound => Issue::Changed,
        _ => Issue::Unsupported,
    })?;
    if reading.origin() != Some(origin) || !target.source.still_local() {
        return Err(Issue::Changed);
    }
    Ok(reading)
}

fn version(target: &ContainerTarget, state: &Reading) -> String {
    // Never put raw engine names, labels or image strings in the journal
    // or privileged request. Different local endpoints have distinct receipts.
    proof::content(
        "container-cpu-local",
        Some(&format!("{target:?}/{}", state.receipt())),
    )
}

impl Grant {
    fn load(target: &ContainerTarget, state: &Reading) -> Result<Self, Issue> {
        if state.configured().is_none() && state.quota().is_none() {
            return Err(Issue::Unsupported);
        }
        if !state.can_edit(&Limit::Cores(String::new())) && !state.can_edit(&Limit::Time(None)) {
            return Err(Issue::Denied);
        }
        if target.scope() == LocalRuntime::DockerSystem && !polkit::config_helper_available() {
            return Err(Issue::NoHelper);
        }
        let session = Session::open(Kind::Container).map_err(|_| Issue::NoSession)?;
        let prior = session
            .latest(&state.key().scope(), &version(target, state))
            .map_err(|_| Issue::NoSession)?
            .map(|entry| {
                let value = entry
                    .original()
                    .and_then(Limit::parse)
                    .ok_or(Issue::NoSession)?;
                Ok((entry.nonce().to_owned(), value))
            })
            .transpose()?;
        Ok(Self { session, prior })
    }
}

impl Review {
    pub async fn inspect(target: &ContainerTarget) -> Result<Self, Issue> {
        let target = target.clone();
        tokio::task::spawn_blocking(move || {
            let before = observe(&target)?;
            let grant = Grant::load(&target, &before);
            Ok(Self {
                target,
                before,
                grant,
            })
        })
        .await
        .map_err(|_| Issue::Unsupported)?
    }

    pub fn state(&self) -> &Reading {
        &self.before
    }
    pub fn readonly(&self) -> Option<Issue> {
        self.grant.as_ref().err().copied()
    }
    pub fn previous(&self) -> Option<&Limit> {
        // A new thread with a restricted affinity can temporarily prevent a
        // core restore. Do not disable independent time controls as a result.
        let value = &self.grant.as_ref().ok()?.prior.as_ref()?.1;
        self.before.plan(Operation::Undo, value)?;
        Some(value)
    }
    pub fn has_record(&self) -> bool {
        self.grant.as_ref().is_ok_and(|g| g.prior.is_some())
    }

    pub fn proposed(&self, choice: &Choice) -> Option<Limit> {
        self.grant.as_ref().ok()?;
        let (op, limit) = match choice {
            Choice::Set(value) => (Operation::Save, value),
            Choice::Undo => (Operation::Undo, self.previous()?),
        };
        self.before.plan(op, limit)?;
        Some(limit.clone())
    }

    pub fn quota_presets(&self) -> Vec<(u64, Limit)> {
        let Some(current) = self.before.quota() else {
            return vec![];
        };
        // An integer percentage of one logical CPU. Never round a period
        // or display a choice the kernel cannot express exactly.
        [
            25, 50, 75, 100, 150, 200, 300, 400, 600, 800, 1200, 1600, 2400, 3200, 4800, 6400,
        ]
        .into_iter()
        .filter_map(|percent| {
            let numerator = current.period.checked_mul(percent)?;
            if numerator % 100 != 0 {
                return None;
            }
            let limit = Limit::Time(Some(numerator / 100));
            Some((percent, self.proposed(&Choice::Set(limit))?))
        })
        .collect()
    }
}
