//! Bind an explicit selection to one kernel revision and to this user's
//! private runtime receipt. A manager taking over during authorization
//! vetoes the COMMIT frame. Receipt publication requires a final readback.

use super::{Issue, Session};
use crate::{
    fs_safe::effective_uid,
    polkit::{self, PkexecError},
};
use niridesk_config::{
    history::History,
    profile::{Key, Reading, Request, kernel},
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
    current: Reading,
    session: Session,
    undo: Option<(String, String)>,
}

async fn observe(key: Key) -> io::Result<Reading> {
    tokio::task::spawn_blocking(move || kernel::observe(key))
        .await
        .map_err(|_| io::Error::other("firmware observation interrupted"))?
}

impl Action {
    pub(super) fn load(current: Reading, session: Session) -> Result<Self, Issue> {
        let receipt = session
            .latest(&current.key().scope(), &current.version())
            .map_err(|_| Issue::NoSession)?;
        let undo = receipt
            .map(|entry| {
                let previous = entry.original().ok_or(Issue::NoSession)?;
                current.change(previous).ok_or(Issue::NoSession)?;
                Ok((entry.nonce().to_owned(), previous.to_owned()))
            })
            .transpose()?;
        Ok(Self {
            current,
            session,
            undo,
        })
    }

    pub fn current(&self) -> &str {
        self.current.current()
    }
    pub fn proposed(&self, selection: &Selection) -> Option<String> {
        match selection {
            Selection::Preset(value) => self.current.change(value).map(|v| v.current().to_owned()),
            Selection::Undo => self.undo.as_ref().map(|(_, value)| value.clone()),
        }
    }

    async fn ready<R>(
        &self,
        active: &AtomicBool,
        journal: (u64, u64),
        read: impl FnOnce(Key) -> R,
    ) -> bool
    where
        R: Future<Output = io::Result<Reading>>,
    {
        if !active.load(Ordering::Acquire) {
            return false;
        }
        if read(self.current.key()).await.as_ref().ok() != Some(&self.current) {
            return false;
        }
        let valid = self
            .session
            .journal(&self.current.key().scope(), false)
            .and_then(|dir| dir.identity())
            .ok()
            == Some(journal);
        valid && active.load(Ordering::Acquire)
    }

    /// GTK clears the shared flag when the card closes. After COMMIT the
    /// helper must finish its own revalidation and journal even if the UI
    /// disappears. A stale UI can no longer start a fresh privileged write.
    pub async fn apply(&self, selection: Selection, active: Arc<AtomicBool>) -> Result<(), Issue> {
        if !active.load(Ordering::Acquire) {
            return Err(Issue::Cancelled);
        }
        self.submit(selection, observe, |request, body, journal| async move {
            if !active.load(Ordering::Acquire) {
                return Err(Issue::Cancelled);
            }
            let ready = self.ready(&active, journal, observe);
            polkit::profile::apply(&request, body.as_deref(), ready)
                .await
                .map_err(authorization)
        })
        .await
    }

    pub(super) async fn submit<R, F>(
        &self,
        selection: Selection,
        observe: impl Fn(Key) -> R,
        submit: impl FnOnce(Request, Option<String>, (u64, u64)) -> F,
    ) -> Result<(), Issue>
    where
        R: Future<Output = io::Result<Reading>>,
        F: Future<Output = Result<String, Issue>>,
    {
        let old = &self.current;
        let key = old.key();
        let scope = key.scope();
        let base = old.version();
        let target = self.proposed(&selection).ok_or(Issue::InvalidSelection)?;
        let next = old.change(&target).ok_or(Issue::InvalidSelection)?;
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
        if observe(key).await.as_ref().ok() != Some(old) {
            return Err(Issue::Changed);
        }
        let dir = self
            .session
            .journal(&scope, true)
            .map_err(|_| Issue::NoSession)?;
        let journal = dir.identity().map_err(|_| Issue::NoSession)?;
        let history =
            History::begin(&dir, &scope, effective_uid(), &base).map_err(|_| Issue::Changed)?;
        if operation == Operation::Undo
            && history.undo(&nonce).map_err(|_| Issue::Changed)?.original() != Some(target.as_str())
        {
            return Err(Issue::Changed);
        }
        let pending = history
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
        let receipt = submit(
            request,
            (operation == Operation::Save).then_some(target),
            journal,
        )
        .await?;
        if desired != receipt || observe(key).await.as_ref().ok() != Some(&next) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn approval_veto_precedes_a_write_and_includes_the_private_journal() {
        use crate::hardware_control::journal::Kind;
        use crate::system_ops::create_unique_stage_dir;
        use std::future::ready;
        let root = create_unique_stage_dir("endurance-approval").unwrap();
        let session = Session::at(root.0.clone(), Kind::Platform).unwrap();
        let current = Reading::from_identity(
            Key::new("platform-profile-1").unwrap(),
            "a".repeat(64),
            "balanced quiet",
            "balanced",
        )
        .unwrap();
        let scope = current.key().scope();
        let stamp = session.journal(&scope, true).unwrap().identity().unwrap();
        let action = Action::load(current.clone(), session).unwrap();
        let active = Arc::new(AtomicBool::new(true));
        assert!(
            action
                .ready(&active, stamp, |_| ready(Ok(current.clone())))
                .await
        );
        assert!(
            !action
                .ready(&active, stamp, |_| ready(Ok(current
                    .change("quiet")
                    .unwrap())))
                .await
        );
        assert!(
            !action
                .ready(&active, stamp, |_| {
                    active.store(false, Ordering::Release);
                    ready(Ok(current.clone()))
                })
                .await
        );
        assert_eq!(
            action.apply(Selection::Undo, active.clone()).await,
            Err(Issue::Cancelled)
        );
        active.store(true, Ordering::Release);
        let journal = root.0.join("niridesk/platform").join(scope);
        std::fs::rename(&journal, root.0.join("moved")).unwrap();
        std::fs::create_dir(&journal).unwrap();
        assert!(
            !action
                .ready(&active, stamp, |_| ready(Ok(current.clone())))
                .await
        );
    }

    #[test]
    fn helper_diagnostics_never_escape_typed_outcomes() {
        for (code, issue) in [
            (126, Issue::Cancelled),
            (127, Issue::Denied),
            (2, Issue::InvalidSelection),
            (4, Issue::Changed),
            (5, Issue::Denied),
            (6, Issue::Unconfirmed),
            (31, Issue::Unconfirmed),
        ] {
            for raw in ["", " ", "raw\n\u{202e}private\u{0007}"] {
                assert_eq!(authorization(PkexecError::from_exit(code, raw)), issue);
            }
        }
        assert_eq!(authorization(PkexecError::NotFound), Issue::NoHelper);
    }
}
