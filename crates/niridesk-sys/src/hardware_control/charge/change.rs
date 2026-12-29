//! Session-bound charge receipts. A save must match a preset and the
//! observed lower threshold. Undo may restore a non-preset only if the
//! actor's journal still agrees with the independently authorized helper.

use super::{Issue, Session};
use crate::{
    fs_safe::effective_uid,
    polkit::{self, PkexecError},
};
use niridesk_config::{
    charge::{Key, Reading, Request, kernel, percentage},
    history::History,
    proof::{self, Operation},
};
use std::io;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Selection {
    Preset(u8),
    Undo,
}

#[derive(Clone)]
pub struct Action {
    current: Reading,
    session: Session,
    undo: Option<(String, u8)>,
}

impl Action {
    pub(super) fn load(current: Reading, session: Session) -> Result<Self, Issue> {
        let receipt = session
            .latest(&current.key().scope(), &current.version())
            .map_err(|_| Issue::NoSession)?;
        let undo = receipt
            .map(|entry| {
                let previous = entry
                    .original()
                    .and_then(percentage)
                    .ok_or(Issue::NoSession)?;
                current
                    .change(previous, Operation::Undo)
                    .ok_or(Issue::NoSession)?;
                Ok((entry.nonce().to_owned(), previous))
            })
            .transpose()?;
        Ok(Self {
            current,
            session,
            undo,
        })
    }

    pub fn current(&self) -> u8 {
        self.current.end()
    }

    pub fn proposed(&self, selection: Selection) -> Option<u8> {
        match selection {
            Selection::Preset(n) => self.current.change(n, Operation::Save).map(|v| v.end()),
            Selection::Undo => self.undo.as_ref().map(|(_, n)| *n),
        }
    }

    pub async fn apply(&self, selection: Selection) -> Result<(), Issue> {
        self.submit(selection, kernel::observe, |request, body| async move {
            polkit::charge::apply(&request, body)
                .await
                .map_err(authorization)
        })
        .await
    }

    pub(super) async fn submit<F: Future<Output = Result<String, Issue>>>(
        &self,
        selection: Selection,
        observe: impl Fn(&Key) -> io::Result<Reading>,
        submit: impl FnOnce(Request, Option<u8>) -> F,
    ) -> Result<(), Issue> {
        let old = &self.current;
        let key = old.key();
        let scope = key.scope();
        let base = old.version();
        let (operation, nonce) = match selection {
            Selection::Preset(_) => (
                Operation::Save,
                proof::new_nonce().map_err(|_| Issue::NoSession)?,
            ),
            Selection::Undo => (
                Operation::Undo,
                self.undo.as_ref().ok_or(Issue::InvalidSelection)?.0.clone(),
            ),
        };
        let target = self.proposed(selection).ok_or(Issue::InvalidSelection)?;
        let next = old
            .change(target, operation)
            .ok_or(Issue::InvalidSelection)?;
        if observe(key).as_ref().ok() != Some(old) {
            return Err(Issue::Changed);
        }
        let dir = self
            .session
            .journal(&scope, true)
            .map_err(|_| Issue::NoSession)?;
        let history =
            History::begin(&dir, &scope, effective_uid(), &base).map_err(|_| Issue::Changed)?;
        if operation == Operation::Undo
            && history
                .undo(&nonce)
                .map_err(|_| Issue::Changed)?
                .original()
                .and_then(percentage)
                != Some(target)
        {
            return Err(Issue::Changed);
        }
        let pending = history
            .prepare(operation, &nonce, Some(&old.end().to_string()))
            .map_err(|_| Issue::NoSession)?;
        let desired = next.version();
        let req = Request {
            key: key.clone(),
            operation,
            base,
            desired: desired.clone(),
            nonce,
        };
        let receipt = submit(req, (operation == Operation::Save).then_some(target)).await?;
        if desired != receipt || observe(key).as_ref().ok() != Some(&next) {
            return Err(Issue::Unconfirmed);
        }
        dir.verify()
            .and_then(|()| pending.complete(&receipt))
            .map_err(|_| Issue::Unconfirmed)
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
        PkexecError::CommandFailed { code: 2, .. } => Issue::InvalidSelection,
        _ => Issue::Unconfirmed,
    }
}
