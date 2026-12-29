//! One approved write, followed by a read even after rejection or timeout.
//! Never infer success from a method reply. Unknown outcomes require another
//! inspection, and only a verified post-state can produce an inverse.

use super::super::types_and_encode::NmSettingsMap;
use super::{
    DnsChange, DnsDevice, DnsIssue, DnsResult, DnsReview, DnsScope,
    bus::{self, Broker, READ_TIMEOUT},
    policy::untouched,
};
use std::time::Duration;

pub(super) struct Observation {
    pub review: DnsReview,
    pub maps: [NmSettingsMap; 2],
}

pub(super) trait Manager {
    async fn observe(&self, target: &DnsDevice) -> Result<Observation, DnsIssue>;
    async fn write(&self, change: &DnsChange, map: &NmSettingsMap) -> Result<(), DnsIssue>;
}

impl Manager for Broker<'_> {
    async fn observe(&self, target: &DnsDevice) -> Result<Observation, DnsIssue> {
        let (state, guard) = tokio::join!(
            self.observe(target),
            crate::net_control::can_edit_dns_locally()
        );
        let mut state = state?;
        state.review.guard = guard.err().map(Into::into);
        Ok(state)
    }
    async fn write(&self, change: &DnsChange, map: &NmSettingsMap) -> Result<(), DnsIssue> {
        self.write(change, map).await
    }
}

async fn observe(manager: &impl Manager, target: &DnsDevice) -> Result<Observation, DnsIssue> {
    tokio::time::timeout(READ_TIMEOUT, manager.observe(target))
        .await
        .map_err(|_| DnsIssue::Timeout)?
}

pub(super) async fn inspect(target: &DnsDevice) -> Result<DnsReview, DnsIssue> {
    tokio::time::timeout(READ_TIMEOUT, async {
        let connection = bus::connect().await?;
        let broker = Broker::open(&connection).await?;
        Ok(observe(&broker, target).await?.review)
    })
    .await
    .map_err(|_| DnsIssue::Timeout)?
}

pub(super) async fn apply(change: DnsChange) -> Result<DnsResult, DnsIssue> {
    static WRITER: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _writer = WRITER.try_lock().map_err(|_| DnsIssue::Busy)?;
    let connection = tokio::time::timeout(READ_TIMEOUT, bus::connect())
        .await
        .map_err(|_| DnsIssue::Timeout)??;
    let broker = tokio::time::timeout(READ_TIMEOUT, Broker::open(&connection))
        .await
        .map_err(|_| DnsIssue::Timeout)??;
    execute(&broker, change).await
}

fn verified(change: &DnsChange, submitted: &Observation, after: &Observation) -> bool {
    let before = &change.before;
    let new = &after.review;
    let field = change.scope.index();
    let other = change.scope.other().index();
    new.device == before.device
        && new.states[field].version != 0
        && new.states[field].version > before.states[field].version
        && new.states[field].policy == change.proposal
        && new.states[other] == before.states[other]
        && untouched(&submitted.maps[field], &after.maps[field])
        && submitted.maps[other] == after.maps[other]
        && match change.scope {
            DnsScope::Live => new.effective.is_some(),
            DnsScope::Saved => new.effective == before.effective,
        }
}

pub(super) async fn execute(
    manager: &impl Manager,
    change: DnsChange,
) -> Result<DnsResult, DnsIssue> {
    let target = &change.before.device;
    let mut current = observe(manager, target).await?;
    if let Some(issue) = current.review.issue(change.scope) {
        return Err(issue);
    }
    if !current.review.accepts(&change) {
        return Err(DnsIssue::Changed);
    }
    let selected = &mut current.maps[change.scope.index()];
    change.proposal.patch(selected)?;
    let result = tokio::time::timeout(Duration::from_secs(45), manager.write(&change, selected))
        .await
        .unwrap_or(Err(DnsIssue::Timeout));
    // A timed-out call may already have committed. Only observations may
    // be repeated. A failure is never followed by a second mutation.
    for delay in [0, 150, 400] {
        if delay > 0 {
            tokio::time::sleep(Duration::from_millis(delay)).await;
        }
        let observed = observe(manager, target).await;
        if let Err(issue) = result {
            return Err(match issue {
                DnsIssue::Cancelled
                | DnsIssue::Permission
                | DnsIssue::Unsupported
                | DnsIssue::Changed
                | DnsIssue::Timeout => issue,
                _ if observed.as_ref().is_ok_and(|o| o.review.accepts(&change)) => issue,
                _ => DnsIssue::Unverified,
            });
        }
        let Ok(after) = observed else {
            break;
        };
        if after.review.device != *target {
            break;
        }
        if !verified(&change, &current, &after) {
            continue;
        }
        let observed = after.review;
        let effective_matches = change.scope == DnsScope::Saved
            || observed
                .effective
                .as_ref()
                .is_some_and(|e| e.matches(&change.proposal));
        if !effective_matches && delay < 400 {
            continue;
        }
        let undo = observed.issue(change.scope).is_none().then(|| DnsChange {
            proposal: change.before.policy(change.scope).clone(),
            before: observed.clone(),
            scope: change.scope,
        });
        return Ok(DnsResult {
            observed,
            undo,
            effective_matches,
        });
    }
    Err(DnsIssue::Unverified)
}
