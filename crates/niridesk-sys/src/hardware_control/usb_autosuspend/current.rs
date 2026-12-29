//! User-side runtime journal for one USB setting. Entries are usable only
//! on the captured instance and policy. The root journal selects the real
//! inverse, so a forged or replaced local receipt cannot direct a write.

use super::super::journal::Session;
use super::{Issue, Value};
use crate::{
    fs_safe::effective_uid,
    polkit::{self, PkexecError},
};
use niridesk_config::{
    history::History,
    proof::{self, Operation},
    usb::{Key, Reading, Request, kernel},
};
use std::io::{self, ErrorKind};

impl Session {
    fn usb_inverse(&self, now: &Reading) -> io::Result<Option<String>> {
        let Some(entry) = self.latest(&now.key().scope(), &now.version())? else {
            return Ok(None);
        };
        if entry.original() != Some(now.value().opposite().text()) {
            return Err(ErrorKind::InvalidData.into());
        }
        Ok(Some(entry.nonce().to_owned()))
    }
}

#[derive(Clone)]
pub struct Action {
    current: Reading,
    session: Session,
    undo: Option<String>,
}

impl Action {
    pub(super) fn load(current: Reading, session: Session) -> Result<Self, Issue> {
        let undo = session
            .usb_inverse(&current)
            .map_err(|_| Issue::NoSession)?;
        Ok(Self {
            current,
            session,
            undo,
        })
    }

    pub fn value(&self) -> Value {
        self.current.value()
    }
    pub fn can_undo(&self) -> bool {
        self.undo.is_some()
    }

    /// A normal save is explicitly confirmed even if it happens to equal
    /// an inverse. Only a verified Undo may consume the previous receipt.
    pub async fn apply(&self, undo: bool) -> Result<(), Issue> {
        self.submit(undo, kernel::observe, |request, body| async move {
            polkit::usb::apply(&request, body)
                .await
                .map_err(authorization)
        })
        .await
    }

    async fn submit<F: Future<Output = Result<String, Issue>>>(
        &self,
        undo: bool,
        observe: impl Fn(&Key) -> io::Result<Reading>,
        submit: impl FnOnce(Request, Option<Value>) -> F,
    ) -> Result<(), Issue> {
        let current = &self.current;
        let key = current.key();
        let scope = key.scope();
        let next = current.opposite();
        let (operation, nonce) = if undo {
            (Operation::Undo, self.undo.clone().ok_or(Issue::NoUndo)?)
        } else {
            (
                Operation::Save,
                proof::new_nonce().map_err(|_| Issue::NoSession)?,
            )
        };
        if observe(key).as_ref().ok() != Some(current) {
            return Err(Issue::Changed);
        }
        let dir = self
            .session
            .journal(&scope, true)
            .map_err(|_| Issue::NoSession)?;
        let base = current.version();
        let history =
            History::begin(&dir, &scope, effective_uid(), &base).map_err(|_| Issue::Changed)?;
        if undo
            && history.undo(&nonce).map_err(|_| Issue::Changed)?.original()
                != Some(next.value().text())
        {
            return Err(Issue::Changed);
        }
        let pending = history
            .prepare(operation, &nonce, Some(current.value().text()))
            .map_err(|_| Issue::NoSession)?;
        let desired = next.version();
        let request = Request {
            key: key.clone(),
            operation,
            base,
            desired: desired.clone(),
            nonce,
        };
        let receipt = submit(request, (!undo).then_some(next.value())).await?;
        if receipt != desired || observe(key).as_ref().ok() != Some(&next) {
            return Err(Issue::Unconfirmed);
        }
        dir.verify()
            .and_then(|()| pending.complete(&receipt))
            .map_err(|_| Issue::Unconfirmed)
    }
}

fn authorization(error: PkexecError) -> Issue {
    match error {
        PkexecError::NotFound => Issue::NoHelper,
        PkexecError::Dismissed => Issue::Cancelled,
        PkexecError::AuthOrExecFailed(_) | PkexecError::CommandFailed { code: 5, .. } => {
            Issue::Denied
        }
        PkexecError::CommandFailed { code: 4, .. } => Issue::Changed,
        PkexecError::CommandFailed { code: 2, .. } => Issue::Unsafe,
        _ => Issue::Unconfirmed,
    }
}

#[cfg(test)]
mod tests;
