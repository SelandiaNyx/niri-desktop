//! Review memory settings for this boot or for the next startup. Each
//! target has its own immutable baseline and single-use inverse. Reading a
//! page does not take locks, authorize writes or inspect package settings.

mod current;
mod startup;
#[cfg(test)]
mod tests;

use crate::system_ops::SystemOpsError;
use current::Current;
pub use niridesk_config::memory::{Edit, Field, Group, live::Reading};
use startup::Startup;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Live,
    Startup,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Issue {
    Unavailable,
    Unsupported,
    ReadOnly,
    Invalid,
    NoChange,
    NoUndo,
    Changed,
    NoHelper,
    Cancelled,
    Denied,
    Unverified,
}

#[derive(Clone)]
pub struct Workspace {
    group: Group,
    current: Current,
    startup: Result<Startup, Issue>,
}

impl Workspace {
    /// All calls that open files or check live state belong on a worker.
    /// No inferred boot defaults. A missing line means no local override.
    pub fn open(group: Group) -> Self {
        Self {
            group,
            current: Current::open(group),
            startup: Startup::open(group),
        }
    }
    pub fn group(&self) -> Group {
        self.group
    }
    pub fn live(&self, field: Field) -> Option<&Reading> {
        self.current.image.get(field)
    }
    pub fn saved(&self, field: Field) -> Option<&str> {
        self.startup.as_ref().ok()?.get(field)
    }
    pub fn issue(&self, scope: Scope) -> Option<Issue> {
        match scope {
            Scope::Live => self.current.issue(),
            Scope::Startup => match &self.startup {
                Ok(s) => s.read_only().then_some(Issue::ReadOnly),
                Err(e) => Some(*e),
            },
        }
    }
    pub fn can_undo(&self, scope: Scope) -> bool {
        self.issue(scope).is_none()
            && match scope {
                Scope::Live => self.current.inverse.is_some(),
                Scope::Startup => self.startup.as_ref().is_ok_and(Startup::can_undo),
            }
    }
    /// Pure availability check for the current draft. Repeat the checks
    /// against the immutable baseline and the kernel before committing.
    pub fn available(&self, scope: Scope, field: Field) -> bool {
        self.issue(scope).is_none()
            && self.live(field).is_some()
            && (scope == Scope::Startup || self.current.writable.contains(&field))
    }

    pub async fn review(&self, scope: Scope, edit: &Edit) -> Result<Review, Issue> {
        if edit.group() != self.group {
            return Err(Issue::Invalid);
        }
        // The structured editor offers only locally advertised THP
        // options. The raw boot editor remains a separate bounded path.
        if edit
            .changes()
            .any(|(field, value)| !self.live(field).is_some_and(|r| r.supports(value)))
        {
            return Err(Issue::Unsupported);
        }
        self.prepare(scope, Some(edit)).await
    }
    pub async fn review_undo(&self, scope: Scope) -> Result<Review, Issue> {
        self.prepare(scope, None).await
    }
    async fn prepare(&self, scope: Scope, edit: Option<&Edit>) -> Result<Review, Issue> {
        if let Some(e) = self.issue(scope) {
            return Err(e);
        }
        match scope {
            Scope::Live => self.current.plan(edit),
            Scope::Startup => self.startup.as_ref().map_err(|e| *e)?.plan(edit).await,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub field: Field,
    pub before: Option<String>,
    pub after: Option<String>,
}

enum Target {
    Live(current::Plan),
    Startup(startup::Plan),
}

/// A single-use proposal. Only the five parsed values go to the UI. Never
/// copy an administrator's raw comments into status labels or logs.
pub struct Review {
    target: Target,
    changes: Vec<Change>,
    undo: bool,
}

impl Review {
    pub fn changes(&self) -> &[Change] {
        &self.changes
    }
    pub fn is_undo(&self) -> bool {
        self.undo
    }
    pub fn scope(&self) -> Scope {
        match self.target {
            Target::Live(_) => Scope::Live,
            Target::Startup(_) => Scope::Startup,
        }
    }
    pub fn removes_file(&self) -> bool {
        matches!(&self.target,Target::Startup(plan) if plan.removes_file())
    }
    /// Consume the exact proposal. Both paths check again after Polkit.
    pub async fn apply(self) -> Result<(), Issue> {
        match self.target {
            Target::Live(plan) => plan.apply(self.undo).await,
            Target::Startup(plan) => plan.apply(self.undo).await,
        }
    }
}

fn translate(error: SystemOpsError) -> Issue {
    match error {
        SystemOpsError::PermissionDenied(s) if s == "config-helper-unavailable" => Issue::NoHelper,
        SystemOpsError::PermissionDenied(s) if s == "config-authorization-cancelled" => {
            Issue::Cancelled
        }
        SystemOpsError::PermissionDenied(_) => Issue::Denied,
        SystemOpsError::Io(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::AlreadyExists | std::io::ErrorKind::WouldBlock
            ) =>
        {
            Issue::Changed
        }
        SystemOpsError::Validation(_) => Issue::Invalid,
        _ => Issue::Unverified,
    }
}
