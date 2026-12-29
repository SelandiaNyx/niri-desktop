//! Immutable, reversible, single-rule edits for Studio's firewall card.
//! A display label or a UFW row number cannot authorize a mutation. Every plan
//! binds the backend, scope, full rule set and inverse argv at confirmation time.
//! Only the selected native operation is elevated. Nothing here flushes a chain,
//! reloads a daemon or restores a snapshot over concurrent administrator changes.

use std::sync::Arc;

use super::rules_parse::{
    FirewallBackendKind, FirewallPortRule, FirewallRulesSnapshot, MAX_FIREWALL_RULES,
};
use super::{environment, probe_and_polkit, ufw};
use crate::system_ops::SystemOpsError;
use niridesk_config::firewall::{Action, Port as RulePort, Request};

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum FirewallIssue {
    #[error("firewall configuration cannot be read completely")]
    Unreadable,
    #[error("a remote session or an SSH service is active or enabled")]
    RemoteAccess,
    #[error("multiple firewall managers or conflicting service states detected")]
    Conflict,
    #[error("the firewall state changed, refresh and confirm again")]
    Stale,
    #[error("an overlapping or custom rule cannot be changed safely")]
    Protected,
    #[error("invalid port range or protocol")]
    Invalid,
    #[error("authorization was cancelled")]
    Cancelled,
    #[error("authorization was denied or the helper is unavailable")]
    Denied,
    #[error("the firewall command failed")]
    Failed,
    #[error("the resulting configuration could not be verified")]
    Unverified,
}

impl From<FirewallIssue> for SystemOpsError {
    fn from(issue: FirewallIssue) -> Self {
        match issue {
            FirewallIssue::Cancelled | FirewallIssue::Denied => {
                Self::PermissionDenied(issue.to_string())
            }
            FirewallIssue::Invalid | FirewallIssue::Protected | FirewallIssue::Stale => {
                Self::Validation(issue.to_string())
            }
            _ => Self::CommandFailed(issue.to_string()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FirewallScope {
    Ipv4,
    Ipv6,
    Runtime(String),
    Permanent(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ScopeData {
    pub scope: FirewallScope,
    // Never reinterpret a sanitized label as an exact UFW tuple.
    pub keys: Vec<String>,
    pub rows: Vec<FirewallPortRule>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FirewallView {
    pub(super) revision: String,
    pub(super) backend: FirewallBackendKind,
    pub(super) active: bool,
    pub(super) issue: Option<FirewallIssue>,
    pub(super) scopes: Vec<ScopeData>,
}

impl FirewallView {
    pub fn backend(&self) -> FirewallBackendKind {
        self.backend
    }
    pub fn active(&self) -> bool {
        self.active
    }
    pub fn issue(&self) -> Option<FirewallIssue> {
        self.issue
    }
    pub fn scopes(&self) -> impl Iterator<Item = &FirewallScope> {
        self.scopes.iter().map(|s| &s.scope)
    }
    pub fn rows(&self, scope: usize) -> &[FirewallPortRule] {
        self.scopes.get(scope).map_or(&[], |s| &s.rows)
    }

    /// Cheap eligibility for a row button. Full overlap and state checks
    /// happen once the selected row is turned into an immutable plan.
    pub fn can_remove(&self, scope: usize, row: usize) -> bool {
        let Ok(data) = self.editable(scope) else {
            return false;
        };
        let Some(key) = data.keys.get(row) else {
            return false;
        };
        match &data.scope {
            FirewallScope::Ipv4 | FirewallScope::Ipv6 => ufw::spec(&data.scope, key).is_some(),
            _ => key.starts_with("service:") || Port::parse(key).is_some(),
        }
    }

    pub(super) fn legacy_snapshot(&self) -> FirewallRulesSnapshot {
        // Legacy readers understand a single firewalld lifetime. Never flatten two
        // indistinguishable copies into what looks like a duplicate active rule.
        let mut rules = self
            .scopes
            .iter()
            .filter(|s| !self.active || !matches!(s.scope, FirewallScope::Permanent(_)))
            .flat_map(|s| s.rows.iter().cloned())
            .collect::<Vec<_>>();
        if self.backend == FirewallBackendKind::Ufw {
            for (n, row) in rules.iter_mut().enumerate() {
                row.rule_num = u32::try_from(n + 1).ok();
            }
        }
        FirewallRulesSnapshot {
            backend: self.backend,
            active: self.active,
            rules,
        }
    }

    fn editable(&self, scope: usize) -> Result<&ScopeData, FirewallIssue> {
        if let Some(issue) = self.issue {
            return Err(issue);
        }
        self.scopes.get(scope).ok_or(FirewallIssue::Stale)
    }

    /// For firewalld, an unchecked allow flag removes an exact port, never
    /// creates a deny rule. The UI labels this operation separately.
    pub fn plan_port(
        self: &Arc<Self>,
        index: usize,
        first: u16,
        last: u16,
        proto: &str,
        allow: bool,
    ) -> Result<FirewallChange, FirewallIssue> {
        let scope = self.editable(index)?;
        let port = Port::new(first, last, proto)?;
        let mut keys = scope.keys.clone();
        let (edit, key) = match &scope.scope {
            FirewallScope::Ipv4 | FirewallScope::Ipv6 => {
                ufw::ensure_distinct(&keys, port, None)?;
                let (edit, key) = ufw::new_rule(&scope.scope, port, allow);
                keys.push(key.clone());
                (edit, key)
            }
            FirewallScope::Runtime(_) | FirewallScope::Permanent(_) => {
                let key = port.target('-');
                if !allow {
                    let n = keys
                        .iter()
                        .position(|k| k == &key)
                        .ok_or(FirewallIssue::Protected)?;
                    return self.plan_remove(index, n);
                }
                ensure_distinct(&keys, port, None)?;
                keys.push(key.clone());
                keys.sort_unstable();
                (self.zone_edit(&scope.scope, true)?, key)
            }
        };
        if keys.len() > MAX_FIREWALL_RULES {
            return Err(FirewallIssue::Protected);
        }
        self.change(index, keys, key, edit)
    }

    pub fn plan_remove(
        self: &Arc<Self>,
        index: usize,
        row: usize,
    ) -> Result<FirewallChange, FirewallIssue> {
        let scope = self.editable(index)?;
        let key = scope.keys.get(row).ok_or(FirewallIssue::Stale)?.clone();
        let edit = match &scope.scope {
            FirewallScope::Ipv4 | FirewallScope::Ipv6 => {
                let offset = if scope.scope == FirewallScope::Ipv6 {
                    self.scopes.first().map_or(0, |s| s.keys.len())
                } else {
                    0
                };
                ufw::remove_rule(scope, row, offset)?
            }
            FirewallScope::Runtime(_) | FirewallScope::Permanent(_) => {
                if !key.starts_with("service:") {
                    let port = Port::parse(&key).ok_or(FirewallIssue::Protected)?;
                    ensure_distinct(&scope.keys, port, Some(row))?;
                }
                self.zone_edit(&scope.scope, false)?
            }
        };
        let mut keys = scope.keys.clone();
        keys.remove(row);
        self.change(index, keys, key, edit)
    }

    fn change(
        self: &Arc<Self>,
        index: usize,
        keys: Vec<String>,
        key: String,
        edit: Edit,
    ) -> Result<FirewallChange, FirewallIssue> {
        let mut after = self.as_ref().clone();
        let scope = &mut after.scopes[index];
        *scope = match &scope.scope {
            FirewallScope::Ipv4 | FirewallScope::Ipv6 => ufw::from_keys(scope.scope.clone(), keys)?,
            _ => probe_and_polkit::zone_from_keys(scope.scope.clone(), keys)?,
        };
        Ok(FirewallChange {
            before: self.clone(),
            after: Arc::new(after),
            index,
            key,
            edit,
            live_receipt: None,
        })
    }

    fn zone_edit(&self, scope: &FirewallScope, adding: bool) -> Result<Edit, FirewallIssue> {
        if matches!(scope, FirewallScope::Runtime(_)) && !self.active {
            return Err(FirewallIssue::Stale);
        }
        Ok(Edit {
            adding,
            position: None,
        })
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Port<'a> {
    pub first: u16,
    pub last: u16,
    pub proto: &'a str,
}

impl<'a> Port<'a> {
    pub fn new(first: u16, last: u16, proto: &'a str) -> Result<Self, FirewallIssue> {
        if first == 0 || last < first || !matches!(proto, "tcp" | "udp") {
            return Err(FirewallIssue::Invalid);
        }
        Ok(Self { first, last, proto })
    }

    fn parse(key: &'a str) -> Option<Self> {
        let (num, proto) = key.split_once('/')?;
        let (lo, hi) = num.split_once('-').unwrap_or((num, num));
        let port = Self::new(lo.parse().ok()?, hi.parse().ok()?, proto).ok()?;
        (port.target('-') == key).then_some(port)
    }

    pub fn number(self, separator: char) -> String {
        if self.first == self.last {
            self.first.to_string()
        } else {
            format!("{}{separator}{}", self.first, self.last)
        }
    }

    fn target(self, separator: char) -> String {
        format!("{}/{}", self.number(separator), self.proto)
    }
}

fn ensure_distinct(
    keys: &[String],
    port: Port<'_>,
    skip: Option<usize>,
) -> Result<(), FirewallIssue> {
    for (i, key) in keys.iter().enumerate() {
        if Some(i) == skip || !key.ends_with(&format!("/{}", port.proto)) {
            continue;
        }
        let other = Port::parse(key).ok_or(FirewallIssue::Protected)?;
        // Adjacent ranges may be coalesced by firewalld, destroying the
        // boundaries we need to restore an exact, independently owned rule.
        if port.first <= other.last.saturating_add(1) && other.first <= port.last.saturating_add(1)
        {
            return Err(FirewallIssue::Protected);
        }
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub(super) struct Edit {
    pub adding: bool,
    // Present only when restoring an exact user rule into its original
    // place. Deletion always uses the full tuple, never a row number.
    pub position: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct FirewallChange {
    before: Arc<FirewallView>,
    after: Arc<FirewallView>,
    index: usize,
    key: String,
    edit: Edit,
    // A temporary rule is only removable through the exact, single-use
    // receipt returned for its addition. No port index is authoritative.
    live_receipt: Option<String>,
}

impl FirewallChange {
    pub fn scope(&self) -> &FirewallScope {
        &self.before.scopes[self.index].scope
    }
    pub fn adding(&self) -> bool {
        self.edit.adding
    }
    pub fn matches(&self, current: &FirewallView) -> bool {
        self.before.as_ref() == current
    }
    pub fn target(&self) -> String {
        ufw::spec(self.scope(), &self.key)
            .map_or_else(|| self.key.clone(), |(port, _)| port.target('-'))
    }
    pub fn allows(&self) -> bool {
        !self.key.starts_with("deny ")
    }

    fn action(&self) -> Result<Action, FirewallIssue> {
        let add = self.adding();
        Ok(match self.scope() {
            family @ (FirewallScope::Ipv4 | FirewallScope::Ipv6) => {
                let port = RulePort::parse(&self.target()).ok_or(FirewallIssue::Invalid)?;
                let insert = if add { self.edit.position } else { None };
                Action::Ufw {
                    v6: *family == FirewallScope::Ipv6,
                    allow: self.allows(),
                    add,
                    port,
                    insert,
                }
            }
            FirewallScope::Runtime(zone) | FirewallScope::Permanent(zone) => Action::Zone {
                zone: zone.clone(),
                permanent: matches!(self.scope(), FirewallScope::Permanent(_)),
                add,
                key: self.key.clone(),
            },
        })
    }

    /// Pass only typed fields to the helper. On READY, recheck the target,
    /// revision and sessions before authorizing the single mutation.
    pub async fn apply(self) -> Result<Self, FirewallIssue> {
        let _guard = environment::MutationGuard::acquire()?;
        let approved = self.before.clone();
        let transient = matches!(self.scope(), FirewallScope::Runtime(_));
        let version = if transient && !self.adding() {
            self.live_receipt
                .as_deref()
                .ok_or(FirewallIssue::Protected)?
        } else {
            &approved.revision
        };
        let request = Request::new(crate::fs_safe::effective_uid(), self.action()?, version)?;
        let receipt = (transient && self.adding()).then(|| request.receipt());
        let mut plan = self;
        if transient {
            // The public snapshot should stay byte-identical; the helper
            // checks both live sets under its lock and stores a private
            // one-step proof. Never insert a guessed row in the table.
            plan.after = approved.clone();
        }
        let mut inverse = plan
            .execute(probe_and_polkit::probe_firewall_view, move |_| async move {
                environment::submit(&request, async {
                    let current = probe_and_polkit::probe_firewall_view().await;
                    if let Some(issue) = current.issue {
                        return Err(issue);
                    }
                    (current == *approved)
                        .then_some(())
                        .ok_or(FirewallIssue::Stale)
                })
                .await
            })
            .await?;
        inverse.live_receipt = receipt;
        Ok(inverse)
    }

    async fn execute<R, W>(
        mut self,
        mut read: impl FnMut() -> R,
        write: impl FnOnce(Action) -> W,
    ) -> Result<Self, FirewallIssue>
    where
        R: Future<Output = FirewallView>,
        W: Future<Output = Result<(), FirewallIssue>>,
    {
        let current = read().await;
        if let Some(issue) = current.issue {
            return Err(issue);
        }
        if !self.matches(&current) {
            return Err(FirewallIssue::Stale);
        }
        let result = write(self.action()?).await;
        if matches!(
            result,
            Err(FirewallIssue::Failed | FirewallIssue::Unverified) | Ok(())
        ) {
            let observed = read().await;
            // Receipt and both rule scopes must agree. The actual content
            // version replaces the prediction and binds the inverse.
            let mut expected = self.after.as_ref().clone();
            if self.before != self.after {
                expected.revision = observed.revision.clone();
            }
            if observed != expected || result.is_err() {
                if observed == current && result == Err(FirewallIssue::Failed) {
                    return Err(FirewallIssue::Failed);
                }
                return Err(FirewallIssue::Unverified);
            }
            self.after = Arc::new(observed);
        }
        result?;
        std::mem::swap(&mut self.before, &mut self.after);
        self.edit.adding = !self.edit.adding;
        Ok(self)
    }
}

#[cfg(test)]
mod tests;
