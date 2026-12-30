//! One private before-image and a checked, single write. Only the system
//! route can request a Polkit action. Only the original user can write an
//! explicitly delegated control. Neither path retries a failed write.

use super::*;
use crate::polkit::PkexecError;
use niridesk_config::{container_cpu::Request, history::History};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

impl Review {
    fn current(&self) -> bool {
        observe(&self.target).as_ref().ok() == Some(&self.before)
    }

    fn ready(&self, active: &AtomicBool, stamp: (u64, u64)) -> bool {
        active.load(Ordering::Acquire)
            && self.current()
            && self.grant.as_ref().is_ok_and(|g| {
                g.session
                    .journal(&self.before.key().scope(), false)
                    .and_then(|dir| dir.identity())
                    .ok()
                    == Some(stamp)
            })
            && active.load(Ordering::Acquire)
    }

    pub async fn apply(&self, choice: Choice, active: Arc<AtomicBool>) -> Result<(), Issue> {
        if !active.load(Ordering::Acquire) {
            return Err(Issue::Cancelled);
        }
        let grant = self.grant.as_ref().map_err(|e| *e)?;
        let selected = self.proposed(&choice).ok_or(Issue::Invalid)?;
        let (operation, nonce) = match choice {
            Choice::Undo => (
                Operation::Undo,
                grant.prior.as_ref().ok_or(Issue::Invalid)?.0.clone(),
            ),
            Choice::Set(_) => (
                Operation::Save,
                proof::new_nonce().map_err(|_| Issue::NoSession)?,
            ),
        };
        let before = &self.before;
        let next = before.plan(operation, &selected).ok_or(Issue::Invalid)?;
        let original = before.original(&selected).ok_or(Issue::Invalid)?;
        let scope = before.key().scope();
        if !self.current() {
            return Err(Issue::Changed);
        }
        let dir = grant
            .session
            .journal(&scope, true)
            .map_err(|_| Issue::NoSession)?;
        let stamp = dir.identity().map_err(|_| Issue::NoSession)?;
        let history = History::begin(
            &dir,
            &scope,
            effective_uid(),
            &version(&self.target, before),
        )
        .map_err(|_| Issue::Changed)?;
        if operation == Operation::Undo
            && history.undo(&nonce).map_err(|_| Issue::Changed)?.original()
                != Some(&selected.encode())
        {
            return Err(Issue::Changed);
        }
        let prepared = history
            .prepare(operation, &nonce, Some(&original.encode()))
            .map_err(|_| Issue::NoSession)?;
        if !active.load(Ordering::Acquire) {
            return Err(Issue::Cancelled);
        }
        let system = self.target.scope() == LocalRuntime::DockerSystem;
        if system {
            let request = Request {
                key: before.key().clone(),
                operation,
                base: before.version(),
                desired: next.version(),
                nonce,
            };
            // Verification is deliberately lazy. A closed row, replaced
            // socket, PID or parent budget revokes the request during Polkit.
            let ready = async { self.ready(&active, stamp) };
            let result = polkit::container_cpu::apply(
                &request,
                (operation == Operation::Save).then_some(&selected),
                ready,
            )
            .await
            .map_err(authorization)?;
            if result != request.desired {
                return Err(Issue::Unconfirmed);
            }
        } else {
            if !self.ready(&active, stamp) {
                return Err(Issue::Changed);
            }
            if kernel::change(before, &next, &selected, || {
                active.load(Ordering::Acquire)
                    && self.target.source.still_local()
                    && dir.verify().is_ok()
            })
            .is_err()
            {
                return Err(if self.current() {
                    Issue::Denied
                } else {
                    Issue::Unconfirmed
                });
            }
        }
        if observe(&self.target).as_ref().ok() != Some(&next) {
            return Err(Issue::Unconfirmed);
        }
        if dir
            .verify()
            .and_then(|()| prepared.complete(&version(&self.target, &next)))
            .is_err()
        {
            // Restore only our own verified write if the user-side journal
            // fails. A failed system receipt must never cause reauthorization.
            if !system
                && observe(&self.target).as_ref().ok() == Some(&next)
                && kernel::change(&next, before, &original, || {
                    self.target.source.still_local()
                })
                .is_ok()
                && self.current()
            {
                return Err(Issue::NoSession);
            }
            return Err(Issue::Unconfirmed);
        }
        Ok(())
    }
}

fn authorization(error: PkexecError) -> Issue {
    match error {
        PkexecError::Dismissed => Issue::Cancelled,
        PkexecError::NotFound => Issue::NoHelper,
        PkexecError::AuthOrExecFailed(_) | PkexecError::CommandFailed { code: 5, .. } => {
            Issue::Denied
        }
        PkexecError::CommandFailed { code: 4, .. } => Issue::Changed,
        PkexecError::CommandFailed { code: 2, .. } => Issue::Invalid,
        _ => Issue::Unconfirmed,
    }
}
