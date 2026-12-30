//! Keep one CPUFreq review bound to the kernel revision, policy owners
//! and this session's receipt. A dismissed page vetoes dispatch while
//! authentication is pending. Acknowledgment alone is never a readback.

use super::{Issue, Key, Session};
use crate::{
    fs_safe::effective_uid,
    polkit::{self, PkexecError},
};
use niridesk_config::{
    cpu::{Reading, Request, kernel},
    history::History,
    proof::{self, Operation},
};
use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Selection {
    Preset(String),
    Undo,
}

#[derive(Clone)]
pub struct Action {
    before: Reading,
    session: Session,
    previous: Option<(String, String)>,
}

async fn observe(key: Key) -> io::Result<Reading> {
    tokio::task::spawn_blocking(move || kernel::observe(key))
        .await
        .map_err(|_| io::Error::other("CPU observation interrupted"))?
}

impl Action {
    pub(super) fn load(before: Reading, session: Session) -> Result<Self, Issue> {
        let saved = session
            .latest(&before.key().scope(), &before.version())
            .map_err(|_| Issue::NoSession)?;
        let previous = saved
            .map(|receipt| {
                let original = receipt.original().ok_or(Issue::NoSession)?;
                before.change(original).ok_or(Issue::NoSession)?;
                Ok((receipt.nonce().into(), original.into()))
            })
            .transpose()?;
        Ok(Self {
            before,
            session,
            previous,
        })
    }

    pub fn key(&self) -> Key {
        self.before.key()
    }
    pub fn current(&self) -> &str {
        self.before.current()
    }

    pub fn proposed(&self, selection: &Selection) -> Option<String> {
        match selection {
            Selection::Preset(value) => self
                .before
                .change(value)
                .map(|target| target.current().to_owned()),
            Selection::Undo => self.previous.as_ref().map(|(_, value)| value.clone()),
        }
    }

    pub async fn apply(&self, selection: Selection, active: Arc<AtomicBool>) -> Result<(), Issue> {
        if !active.load(Ordering::Acquire) {
            return Err(Issue::Cancelled);
        }
        self.submit(selection, observe, |req, body, stamp| async move {
            if !active.load(Ordering::Acquire) {
                return Err(Issue::Cancelled);
            }
            let ready = self.ready(&active, stamp, observe);
            polkit::cpu::apply(&req, body.as_deref(), ready)
                .await
                .map_err(authorization)
        })
        .await
    }

    pub(super) async fn ready<R: Future<Output = io::Result<Reading>>>(
        &self,
        active: &AtomicBool,
        stamp: (u64, u64),
        inspect: impl FnOnce(Key) -> R,
    ) -> bool {
        if !active.load(Ordering::Acquire)
            || inspect(self.key()).await.as_ref().ok() != Some(&self.before)
        {
            return false;
        }
        self.session
            .journal(&self.key().scope(), false)
            .and_then(|dir| dir.identity())
            .ok()
            == Some(stamp)
            && active.load(Ordering::Acquire)
    }

    pub(super) async fn submit<R, F>(
        &self,
        selection: Selection,
        inspect: impl Fn(Key) -> R,
        send: impl FnOnce(Request, Option<String>, (u64, u64)) -> F,
    ) -> Result<(), Issue>
    where
        R: Future<Output = io::Result<Reading>>,
        F: Future<Output = Result<String, Issue>>,
    {
        let target = self.proposed(&selection).ok_or(Issue::InvalidSelection)?;
        let old = &self.before;
        let next = old.change(&target).ok_or(Issue::InvalidSelection)?;
        let key = self.key();
        let scope = key.scope();
        let operation = if selection == Selection::Undo {
            Operation::Undo
        } else {
            Operation::Save
        };
        let nonce = match operation {
            Operation::Save => proof::new_nonce().map_err(|_| Issue::NoSession)?,
            Operation::Undo => self
                .previous
                .as_ref()
                .ok_or(Issue::InvalidSelection)?
                .0
                .clone(),
        };
        if inspect(key).await.as_ref().ok() != Some(old) {
            return Err(Issue::Changed);
        }
        let dir = self
            .session
            .journal(&scope, true)
            .map_err(|_| Issue::NoSession)?;
        let stamp = dir.identity().map_err(|_| Issue::NoSession)?;
        let base = old.version();
        let transaction =
            History::begin(&dir, &scope, effective_uid(), &base).map_err(|_| Issue::Changed)?;
        if operation == Operation::Undo
            && transaction
                .undo(&nonce)
                .map_err(|_| Issue::Changed)?
                .original()
                != Some(&target)
        {
            return Err(Issue::Changed);
        }
        let prepared = transaction
            .prepare(operation, &nonce, Some(old.current()))
            .map_err(|_| Issue::NoSession)?;
        let desired = next.version();
        let request = Request {
            key,
            operation,
            base,
            desired: desired.clone(),
            nonce,
        };
        let receipt = send(
            request,
            (operation == Operation::Save).then_some(target),
            stamp,
        )
        .await?;
        if receipt != desired || inspect(key).await.as_ref().ok() != Some(&next) {
            return Err(Issue::Unconfirmed);
        }
        dir.verify()
            .and_then(|()| prepared.complete(&receipt))
            .map_err(|_| Issue::Unconfirmed)
    }
}

pub(super) fn authorization(error: PkexecError) -> Issue {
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
