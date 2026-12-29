//! Security card service and UFW policy controls. Separate startup links
//! from live protection, preserve UFW's coupled ENABLED semantics, never
//! start a second manager. Inspect transient firewalld state only when an
//! explicit stop or its inverse is requested. All writes require a review.

mod commit;
pub(crate) use commit::FirewallGate;
pub use commit::FirewallReview;

#[cfg(test)]
mod tests;

use super::{FirewallIssue as Issue, environment::Local};
use crate::system_ops::SystemdUnitAction;
use crate::systemd_ctrl::{self, ServiceError, ServicePlan};
use niridesk_config::firewall::{self, Backend, Inspection, Managers, Rules};
use niridesk_config::services::Snapshot;

type Result<T> = std::result::Result<T, Issue>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FirewallField {
    Protection,
    Startup,
}

impl FirewallField {
    pub const ALL: [Self; 2] = [Self::Protection, Self::Startup];
    fn action(self, next: bool) -> SystemdUnitAction {
        use SystemdUnitAction::*;
        match (self, next) {
            (Self::Startup, true) => Enable,
            (Self::Startup, false) => Disable,
            (Self::Protection, true) => Start,
            (Self::Protection, false) => Stop,
        }
    }
}

impl From<ServiceError> for Issue {
    fn from(error: ServiceError) -> Self {
        match error {
            ServiceError::Cancelled => Self::Cancelled,
            ServiceError::Missing | ServiceError::Denied => Self::Denied,
            ServiceError::Busy | ServiceError::Changed => Self::Stale,
            ServiceError::Timeout
            | ServiceError::Unverified
            | ServiceError::Failed
            | ServiceError::Snapshot => Self::Unverified,
            ServiceError::Incomplete | ServiceError::Unavailable => Self::Unreadable,
            _ => Self::Protected,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
struct State {
    backend: Backend,
    status: Managers,
    protection: bool,
    version: String,
    policy_version: String,
    saved_version: String,
    zone: Option<String>,
    count: usize,
    issue: Option<Issue>,
}

impl State {
    fn load() -> Result<Option<Self>> {
        let mut io = Local::new();
        let status = firewall::managers(&mut io)?;
        if status.conflict {
            return Err(Issue::Conflict);
        }
        let Some(backend) = status.backend else {
            return Ok(None);
        };
        let view = Inspection::read(&mut io, status.clone())?;
        let (protection, zone, count) = match &view.rules {
            Rules::Ufw(rules) => (
                rules.enabled,
                None,
                rules.ipv4.len() + rules.ipv6.as_ref().map_or(0, Vec::len),
            ),
            Rules::Firewalld(zone) => (
                status.unit.running,
                Some(zone.name.clone()),
                zone.saved.len(),
            ),
        };
        let issue = if let Err(issue) = firewall::verify_daemon(&mut io, &status, false) {
            Some(issue.into())
        } else if let Err(issue) = io.remote() {
            Some(issue)
        } else if !view.supported {
            Some(Issue::Protected)
        } else if !crate::polkit::config_helper_available() {
            Some(Issue::Denied)
        } else {
            None
        };
        Ok(Some(Self {
            backend,
            status,
            protection,
            zone,
            count,
            version: view.revision,
            policy_version: view.policy_version,
            saved_version: view.saved_version,
            issue,
        }))
    }
    async fn read() -> Result<Option<Self>> {
        tokio::task::spawn_blocking(Self::load)
            .await
            .map_err(|_| Issue::Unreadable)?
    }
    fn value(&self, field: FirewallField) -> bool {
        match field {
            FirewallField::Protection => self.protection,
            FirewallField::Startup => self.status.unit.enabled,
        }
    }
    fn allows(&self, field: FirewallField) -> Result<()> {
        if let Some(issue) = self.issue {
            return Err(issue);
        }
        if self.status.conflict || self.status.backend != Some(self.backend) {
            return Err(Issue::Conflict);
        }
        if self.backend == Backend::Firewalld
            && field == FirewallField::Protection
            && self.status.unit.running != self.protection
        {
            return Err(Issue::Stale);
        }
        Ok(())
    }
    fn service(&self, field: FirewallField) -> bool {
        field == FirewallField::Startup || self.backend == Backend::Firewalld
    }
    async fn service_snapshot(&self, field: FirewallField) -> Result<Snapshot> {
        let observed = systemd_ctrl::observe_package_service(
            self.backend.unit(),
            self.backend.as_str(),
            field == FirewallField::Startup,
        )
        .await?;
        let snapshot = observed.snapshot;
        if (snapshot.status.active == "active") != self.status.unit.running
            || (snapshot.status.enablement == "enabled") != self.status.unit.enabled
        {
            return Err(Issue::Stale);
        }
        Ok(snapshot)
    }
    async fn propose(&self, field: FirewallField) -> Result<FirewallSwitch> {
        self.allows(field)?;
        let enabled = !self.value(field);
        let plan = if self.service(field) {
            let view = self.service_snapshot(field).await?;
            Some(systemd_ctrl::review_firewall_action(
                self.backend,
                field.action(enabled),
                view,
            )?)
        } else {
            None
        };
        Ok(FirewallSwitch {
            state: self.clone(),
            field,
            enabled,
            plan,
        })
    }
}

/// An unprivileged UFW state is the configured flag only. Its real chain
/// status is checked in the administrator and never inferred from systemd.
#[derive(Clone)]
pub struct FirewallPanel {
    state: State,
    protection: Result<FirewallSwitch>,
    startup: Result<FirewallSwitch>,
    undo: Option<FirewallSwitch>,
}

impl FirewallPanel {
    pub async fn read() -> Result<Option<Self>> {
        let Some(state) = State::read().await? else {
            return Ok(None);
        };
        let (protection, startup) = tokio::join!(
            state.propose(FirewallField::Protection),
            state.propose(FirewallField::Startup)
        );
        let undo = if let Ok(change) = &startup {
            let original = change.clone();
            tokio::task::spawn_blocking(move || {
                let plan = original.plan.as_ref()?;
                let inverse = systemd_ctrl::review_firewall_undo(original.backend(), plan).ok()?;
                Some(FirewallSwitch {
                    plan: Some(inverse),
                    ..original
                })
            })
            .await
            .ok()
            .flatten()
        } else {
            None
        };
        Ok(Some(Self {
            state,
            protection,
            startup,
            undo,
        }))
    }
    pub fn backend(&self) -> Backend {
        self.state.backend
    }
    pub fn value(&self, field: FirewallField) -> bool {
        self.state.value(field)
    }
    pub fn change(&self, field: FirewallField) -> Result<FirewallSwitch> {
        match field {
            FirewallField::Protection => self.protection.clone(),
            FirewallField::Startup => self.startup.clone(),
        }
    }
    pub fn startup_undo(&self) -> Option<FirewallSwitch> {
        self.undo.clone()
    }
    pub fn accepts(&self, other: &FirewallSwitch) -> bool {
        self.change(other.field)
            .is_ok_and(|change| other.same(&change))
    }
}

#[derive(Clone)]
pub struct FirewallSwitch {
    state: State,
    field: FirewallField,
    enabled: bool,
    plan: Option<ServicePlan>,
}

impl FirewallSwitch {
    pub fn backend(&self) -> Backend {
        self.state.backend
    }
    pub fn field(&self) -> FirewallField {
        self.field
    }
    pub fn enabled(&self) -> bool {
        self.enabled
    }
    pub fn links(&self) -> usize {
        self.plan
            .as_ref()
            .map_or(0, ServicePlan::install_link_count)
    }
    pub fn zone(&self) -> Option<&str> {
        self.state.zone.as_deref()
    }
    pub fn rule_count(&self) -> usize {
        self.state.count
    }
    pub fn current(&self, field: FirewallField) -> bool {
        self.state.value(field)
    }
    fn same(&self, other: &Self) -> bool {
        self.state == other.state
            && self.field == other.field
            && self.enabled == other.enabled
            && match (&self.plan, &other.plan) {
                (Some(expected), Some(actual)) => expected.same_firewall_review(actual),
                (None, None) => !self.state.service(self.field),
                _ => false,
            }
    }
}
