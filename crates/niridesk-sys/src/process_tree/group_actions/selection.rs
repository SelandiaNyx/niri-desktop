//! Immutable application-group selection for Studio confirmations. Build
//! this from the complete displayed group, before filtering child rows.
//! Only the worker in verified.rs reads procfs or performs operations.

use std::collections::HashMap;
use std::sync::Arc;

use niridesk_process::{ProcessTarget, TargetError, UserSignal};

use super::super::membership::{UserUnit, user_unit};
use super::super::models_and_classify::{GroupOpSummary, ProcessGroup, is_session_barrier_process};
use super::verified::batch;

/// The displayed path, parent links and PID handles travel together. No
/// serializer or public constructor can turn an application ID into this.
#[derive(Clone)]
pub struct GroupSelection {
    targets: Arc<[ProcessTarget]>,
    claim: Arc<Claim>,
}

impl GroupSelection {
    pub fn count(&self) -> usize {
        self.targets.len()
    }

    pub fn signal(&self, action: UserSignal) -> Result<GroupOpSummary, TargetError> {
        batch(&self.targets, Some(&self.claim), |target| {
            target.signal(action)
        })
    }

    pub fn set_affinity(&self, cpu_ids: &[u32]) -> Result<GroupOpSummary, TargetError> {
        if cpu_ids.is_empty() {
            return Err(TargetError::Invalid);
        }
        batch(&self.targets, Some(&self.claim), |target| {
            target.set_affinity(cpu_ids).map(drop)
        })
    }
}

impl ProcessGroup {
    /// No I/O here. A group containing even one unknown, protected or
    /// inconsistent row remains inspectable with individual actions.
    pub fn control_selection(&self) -> Option<GroupSelection> {
        let uid = self.members.first()?.process.uid;
        let mut targets = Vec::with_capacity(self.members.len());
        for node in &self.members {
            let p = &node.process;
            let target = p.target?;
            if target.pid() != p.pid
                || p.uid != uid
                || !p.owned_by_current_user
                || is_session_barrier_process(p)
                || self.controllable_pids.binary_search(&p.pid).is_err()
            {
                return None;
            }
            targets.push(target);
        }
        let family = self.members.iter().map(|node| {
            let p = &node.process;
            (p.pid, p.ppid, p.cgroup_path.as_str())
        });
        Some(GroupSelection {
            targets: targets.into(),
            claim: Arc::new(Claim::new(uid, family)?),
        })
    }

    /// Compatibility query for immediate callers. A delayed UI action
    /// must retain the selection so a move after confirmation is caught.
    pub fn control_targets(&self) -> Vec<ProcessTarget> {
        self.control_selection()
            .map(|s| s.targets.to_vec())
            .unwrap_or_default()
    }
}

pub(super) struct Claim {
    uid: u32,
    path: String,
    kind: UserUnit,
    parents: HashMap<i32, i32>,
}

impl Claim {
    pub(super) fn new<'a>(
        uid: u32,
        mut family: impl Iterator<Item = (i32, i32, &'a str)>,
    ) -> Option<Self> {
        if uid == 0 {
            return None;
        }
        let first = family.next()?;
        let path = first.2;
        let kind = user_unit(path, uid)?;
        let mut parents = HashMap::new();
        for (pid, parent, scope) in std::iter::once(first).chain(family) {
            if pid <= 1
                || path != scope
                || (kind == UserUnit::Service && parent <= 0)
                || parents.insert(pid, parent).is_some()
            {
                return None;
            }
        }
        // An application scope can intentionally contain independent
        // branches. A service also needs one connected process tree.
        if kind == UserUnit::Service && !connected(&parents) {
            return None;
        }
        Some(Self {
            uid,
            path: path.into(),
            kind,
            parents,
        })
    }

    pub(super) fn contains(&self, uid: u32, pid: i32, parent: i32, path: &str) -> bool {
        self.uid == uid
            && self.path == path
            && self
                .parents
                .get(&pid)
                .is_some_and(|expected| self.kind == UserUnit::Application || *expected == parent)
    }
}

fn connected(parents: &HashMap<i32, i32>) -> bool {
    // Counting roots alone misses a disconnected cycle. Iteration keeps
    // a deeply nested or raced PPID chain off the call stack.
    let mut children = HashMap::<i32, Vec<i32>>::new();
    let mut roots = Vec::new();
    for (&pid, &parent) in parents {
        if parents.contains_key(&parent) {
            children.entry(parent).or_default().push(pid);
        } else {
            roots.push(pid);
        }
    }
    if roots.len() != 1 {
        return false;
    }
    let mut reached = 0;
    while let Some(pid) = roots.pop() {
        reached += 1;
        if let Some(kids) = children.remove(&pid) {
            roots.extend(kids);
        }
    }
    reached == parents.len()
}
