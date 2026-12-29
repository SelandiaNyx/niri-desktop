//! A preview binds the chosen pixels, the current public inode, and the
//! private state root. A private hint cannot authorize a restore: the
//! installed helper checks its own data and the mapped Polkit caller.
//! All calls here are background worker operations, never GTK callbacks.

mod anchor;
use super::{Bitmap, Issue, Program, decoder, installed};
use crate::{
    db::state_root_dir,
    fs_safe::{
        effective_uid,
        transaction::{Directory, Snapshot},
    },
    polkit::{self, PkexecError},
};
use anchor::Anchor;
use niridesk_config::{
    greeter::{self as bg, History, Request},
    proof::{self, Operation},
};
use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
};

#[derive(Clone)]
struct Context {
    state: PathBuf,
    etc: PathBuf,
    uid: u32,
    gid: u32,
}

impl Context {
    fn system() -> Self {
        Self {
            state: state_root_dir(),
            etc: "/etc".into(),
            uid: 0,
            gid: 0,
        }
    }

    fn public(&self) -> Result<Directory, Issue> {
        Directory::open(&self.etc, self.uid).map_err(|_| Issue::Unmanaged)
    }

    fn current(&self) -> Result<Option<Snapshot>, Issue> {
        bg::read_public(&self.public()?, self.gid).map_err(|_| Issue::Unmanaged)
    }
}

#[derive(Clone)]
pub struct Review {
    context: Context,
    anchor: Anchor,
    program: Option<Program>,
    request: Request,
    before: Option<Bitmap>,
    after: Option<Bitmap>,
}

pub async fn prepare(path: &Path) -> Result<Review, Issue> {
    let image = decoder::from_path(path.to_owned()).await?;
    let greeter = installed().ok_or(Issue::NoGreeter)?;
    Review::new(Context::system(), Some(image), Some(greeter))
}

pub fn undo() -> Result<Review, Issue> {
    // Removing our own published image must remain possible even if the
    // greeter or the unprivileged image decoder was removed in the meantime.
    Review::new(Context::system(), None, None)
}

impl Review {
    fn new(
        context: Context,
        image: Option<Bitmap>,
        program: Option<Program>,
    ) -> Result<Self, Issue> {
        let anchor = Anchor::new(&context.state)?;
        let current = context.current()?;
        let previous = if let Some(existing) = current.as_ref() {
            let dir = anchor
                .open(&context.state, false)?
                .child(bg::VERSION.as_ref(), false, true)
                .map_err(|_| Issue::Unmanaged)?;
            bg::latest(&dir, effective_uid(), Some(existing)).map_err(|_| Issue::Unmanaged)?
        } else {
            None
        };

        let (operation, nonce, after) = if let Some(image) = image {
            (
                Operation::Save,
                proof::new_nonce().map_err(|_| Issue::History)?,
                Some(image),
            )
        } else {
            let inverse = previous.ok_or(Issue::NoUndo)?;
            (Operation::Undo, inverse.nonce, inverse.image)
        };
        if after.is_some() {
            bg::check_peers(&context.public()?, context.gid).map_err(|_| Issue::OtherImage)?;
        }
        let request = Request {
            operation,
            nonce,
            base: bg::version(current.as_ref()),
            desired: bg::content(after.as_ref()),
        };
        let before = current
            .map(|v| Bitmap::parse(v.data))
            .transpose()
            .map_err(|_| Issue::Unmanaged)?;
        if before == after {
            return Err(Issue::Unchanged);
        }
        Ok(Self {
            context,
            anchor,
            program,
            request,
            before,
            after,
        })
    }

    pub fn before(&self) -> Option<&Bitmap> {
        self.before.as_ref()
    }
    pub fn after(&self) -> Option<&Bitmap> {
        self.after.as_ref()
    }
    pub fn is_undo(&self) -> bool {
        self.request.operation == Operation::Undo
    }

    fn checked(&self) -> Result<Option<Snapshot>, Issue> {
        self.anchor.pin()?;
        if self
            .program
            .as_ref()
            .is_some_and(|expected| installed().as_ref() != Some(expected))
        {
            return Err(Issue::Changed);
        }
        if self.after.is_some() {
            bg::check_peers(&self.context.public()?, self.context.gid)
                .map_err(|_| Issue::OtherImage)?;
        }
        let file = self.context.current()?;
        if bg::version(file.as_ref()) != self.request.base {
            return Err(Issue::Changed);
        }
        Ok(file)
    }

    pub async fn apply(
        &self,
        visible: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> Result<(), Issue> {
        use std::sync::atomic::Ordering;
        if !visible.load(Ordering::Acquire) {
            return Err(Issue::Cancelled);
        }
        self.submit(|req, body, witness| async move {
            let guard = self.clone();
            let check = async move {
                visible.load(Ordering::Acquire)
                    && tokio::task::spawn_blocking(move || {
                        guard.checked().is_ok() && witness.verify()
                    })
                    .await
                    .unwrap_or(false)
                    && visible.load(Ordering::Acquire)
            };
            polkit::greeter::apply(&req, body.as_ref(), check)
                .await
                .map_err(authorization)
        })
        .await
    }

    async fn submit<F: Future<Output = Result<String, Issue>>>(
        &self,
        send: impl FnOnce(Request, Option<Bitmap>, bg::Witness) -> F,
    ) -> Result<(), Issue> {
        let current = self.checked()?;
        let root = self.anchor.open(&self.context.state, true)?;
        let dir = root
            .child(bg::VERSION.as_ref(), true, true)
            .map_err(|_| Issue::History)?;
        let history = History::begin(&dir, effective_uid(), current.as_ref()).map_err(conflict)?;
        let body = if self.is_undo() {
            None
        } else {
            self.after.clone()
        };
        let pending = history
            .prepare(&self.request, current.as_ref(), body.clone())
            .map_err(conflict)?;
        if pending.desired() != self.after() {
            return Err(Issue::Changed);
        }
        let witness = pending.witness().map_err(conflict)?;
        let receipt = send(self.request.clone(), body, witness).await?;
        let observed = self.context.current().map_err(|_| Issue::Unconfirmed)?;
        if receipt != bg::version(observed.as_ref())
            || root.verify().is_err()
            || dir.verify().is_err()
            || pending.complete(observed.as_ref()).is_err()
        {
            return Err(Issue::Unconfirmed);
        }
        Ok(())
    }
}

fn conflict(err: std::io::Error) -> Issue {
    match err.kind() {
        ErrorKind::AlreadyExists | ErrorKind::WouldBlock => Issue::Changed,
        _ => Issue::History,
    }
}

fn authorization(err: PkexecError) -> Issue {
    match err {
        PkexecError::NotFound => Issue::NoHelper,
        PkexecError::Dismissed => Issue::Cancelled,
        PkexecError::CommandFailed { code: 4, .. } => Issue::Changed,
        PkexecError::AuthOrExecFailed(_) | PkexecError::CommandFailed { code: 5, .. } => {
            Issue::Denied
        }
        _ => Issue::Unconfirmed,
    }
}

#[cfg(test)]
mod tests;
