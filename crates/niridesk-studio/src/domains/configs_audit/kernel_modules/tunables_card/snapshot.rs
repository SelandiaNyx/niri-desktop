//! Presentation values for an already checked policy. Editing these values
//! never grants permission to write. Only the original backend handle can
//! create a review. Synthetic displays in tests carry no such handle.

use super::{Field, Group, Issue, Scope, Workspace};
use niridesk_sys::kernel_tunables::Reading;

pub(super) struct Snapshot {
    pub source: Option<Workspace>,
    pub group: Group,
    pub live: Vec<Reading>,
    pub saved: Vec<(Field, String)>,
    pub available: Vec<(Scope, Field)>,
    pub issues: Vec<(Scope, Issue)>,
    pub undo: Vec<Scope>,
}
impl From<Workspace> for Snapshot {
    fn from(source: Workspace) -> Self {
        let group = source.group();
        let fields = group.fields().iter().copied();
        let live = fields
            .clone()
            .filter_map(|f| source.live(f).cloned())
            .collect();
        let saved = fields
            .clone()
            .filter_map(|f| Some((f, source.saved(f)?.to_owned())))
            .collect();
        let mut available = Vec::new();
        let mut issues = Vec::new();
        let mut undo = Vec::new();
        for scope in [Scope::Live, Scope::Startup] {
            if let Some(error) = source.issue(scope) {
                issues.push((scope, error));
                continue;
            }
            if source.can_undo(scope) {
                undo.push(scope);
            }
            for f in fields.clone().filter(|&f| source.available(scope, f)) {
                available.push((scope, f));
            }
        }
        Self {
            source: Some(source),
            group,
            live,
            saved,
            available,
            issues,
            undo,
        }
    }
}
impl Snapshot {
    pub fn live(&self, field: Field) -> Option<&Reading> {
        self.live.iter().find(|r| r.field() == field)
    }
    pub fn saved(&self, field: Field) -> Option<&str> {
        self.saved
            .iter()
            .find(|(f, _)| *f == field)
            .map(|(_, value)| value.as_str())
    }
    pub fn issue(&self, scope: Scope) -> Option<Issue> {
        self.issues
            .iter()
            .find(|(s, _)| *s == scope)
            .map(|(_, error)| *error)
    }
    pub fn available(&self, scope: Scope, field: Field) -> bool {
        self.available.contains(&(scope, field))
    }
    pub fn can_undo(&self, scope: Scope) -> bool {
        self.undo.contains(&scope)
    }
}
