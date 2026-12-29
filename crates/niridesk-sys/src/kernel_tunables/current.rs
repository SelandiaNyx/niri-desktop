//! Live memory only. A private, per-user receipt survives a Studio restart
//! in this login. The root helper has an independent receipt in /run and
//! accepts no restored bytes from Studio. Never store live undo under HOME.

use super::{Change, Edit, Field, Group, Issue, Review, Target};
use crate::fs_safe::{effective_uid, transaction::Directory};
use crate::polkit::{self, PkexecError};
use niridesk_config::{
    history::{self, History},
    memory::{
        kernel,
        live::{Image, LiveRequest},
    },
    proof::{self, Operation},
};
use std::{
    io::{self, ErrorKind},
    path::PathBuf,
};

#[derive(Clone)]
struct Session {
    root: PathBuf,
    identity: (u64, u64),
    group: Group,
}

impl Session {
    fn open(group: Group) -> io::Result<Self> {
        let uid = effective_uid();
        let root = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(format!("/run/user/{uid}")));
        Self::at(root, group)
    }
    fn at(root: PathBuf, group: Group) -> io::Result<Self> {
        let directory = Directory::open(&root, effective_uid())?;
        directory.require_private()?;
        Ok(Self {
            root,
            identity: directory.identity()?,
            group,
        })
    }
    fn directory(&self, create: bool) -> io::Result<Directory> {
        let root = Directory::open(&self.root, effective_uid())?;
        root.require_private()?;
        if root.identity()? != self.identity {
            return Err(ErrorKind::AlreadyExists.into());
        }
        root.child("niridesk".as_ref(), create, true)?
            .child("memory".as_ref(), create, true)?
            .child(self.group.scope().as_ref(), create, true)
    }
    fn latest(&self, image: &Image) -> io::Result<Option<Inverse>> {
        let dir = match self.directory(false) {
            Ok(dir) => dir,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let Some(record) =
            history::latest(&dir, self.group.scope(), effective_uid(), &image.version()?)?
        else {
            return Ok(None);
        };
        let text = record.original().ok_or(ErrorKind::InvalidData)?;
        let before = Image::decode(self.group, text)?;
        image.changed_fields(&before)?;
        Ok(Some(Inverse {
            before,
            nonce: record.nonce().to_owned(),
        }))
    }
}

#[derive(Clone)]
pub(super) struct Inverse {
    before: Image,
    nonce: String,
}

#[derive(Clone)]
pub(super) struct Current {
    pub image: Image,
    pub(super) writable: Vec<Field>,
    session: Result<Session, Issue>,
    pub inverse: Option<Inverse>,
}

impl Current {
    pub fn open(group: Group) -> Self {
        let image = kernel::snapshot(group);
        let writable = group
            .fields()
            .iter()
            .copied()
            .filter(|&field| image.get(field).is_some_and(kernel::can_write))
            .collect();
        Self::load(image, writable, Session::open(group))
    }
    fn load(image: Image, writable: Vec<Field>, session: io::Result<Session>) -> Self {
        let mut inverse = None;
        let session = session
            .and_then(|session| {
                if !writable.is_empty() {
                    inverse = session.latest(&image)?;
                }
                Ok(session)
            })
            .map_err(|_| Issue::ReadOnly);
        Self {
            image,
            writable,
            session,
            inverse,
        }
    }
    pub fn issue(&self) -> Option<Issue> {
        if self
            .image
            .group()
            .fields()
            .iter()
            .all(|&field| self.image.get(field).is_none())
        {
            return Some(Issue::Unavailable);
        }
        if self.writable.is_empty() {
            return Some(Issue::ReadOnly);
        }
        self.session.as_ref().err().copied()
    }
    pub fn plan(&self, edit: Option<&Edit>) -> Result<Review, Issue> {
        self.prepare(edit, &kernel::snapshot(self.image.group()))
    }
    fn prepare(&self, edit: Option<&Edit>, fresh: &Image) -> Result<Review, Issue> {
        if fresh != &self.image {
            return Err(Issue::Changed);
        }
        let session = self.session.as_ref().map_err(|e| *e)?.clone();
        let (desired, nonce) = match edit {
            Some(edit) => (
                self.image.edited(edit).map_err(|_| Issue::Unsupported)?,
                proof::new_nonce().map_err(|_| Issue::Unavailable)?,
            ),
            None => {
                let saved = self.inverse.as_ref().ok_or(Issue::NoUndo)?;
                let current = session
                    .latest(fresh)
                    .map_err(|_| Issue::Changed)?
                    .ok_or(Issue::Changed)?;
                if current.nonce != saved.nonce || current.before != saved.before {
                    return Err(Issue::Changed);
                }
                (current.before, current.nonce)
            }
        };
        if &desired == fresh {
            return Err(Issue::NoChange);
        }
        let fields = fresh
            .changed_fields(&desired)
            .map_err(|_| Issue::Unsupported)?;
        let mut changes = Vec::new();
        for field in fields {
            if !self.writable.contains(&field) {
                return Err(Issue::ReadOnly);
            }
            changes.push(Change {
                field,
                before: fresh.get(field).map(|r| r.value().to_owned()),
                after: desired.get(field).map(|r| r.value().to_owned()),
            });
        }
        Ok(Review {
            target: Target::Live(Plan {
                session,
                base: fresh.clone(),
                desired,
                nonce,
            }),
            changes,
            undo: edit.is_none(),
        })
    }
}

pub(super) struct Plan {
    session: Session,
    base: Image,
    desired: Image,
    nonce: String,
}

impl Plan {
    pub async fn apply(self, undo: bool) -> Result<(), Issue> {
        self.run(undo, kernel::snapshot, |request, body| async move {
            polkit::apply_live_config(&request, body.as_deref())
                .await
                .map_err(authorization)
        })
        .await
    }

    // Inject only within this private module for deterministic interruption
    // and authorization tests. Production always uses the installed helper.
    async fn run<F>(
        &self,
        undo: bool,
        snapshot: impl Fn(Group) -> Image,
        submit: impl FnOnce(LiveRequest, Option<String>) -> F,
    ) -> Result<(), Issue>
    where
        F: std::future::Future<Output = Result<String, Issue>>,
    {
        let group = self.base.group();
        let base = self.base.version().map_err(|_| Issue::Invalid)?;
        let desired = self.desired.version().map_err(|_| Issue::Invalid)?;
        let next = self.desired.encode().map_err(|_| Issue::Invalid)?;
        let dir = self.session.directory(true).map_err(|_| Issue::ReadOnly)?;
        let history = History::begin(&dir, group.scope(), effective_uid(), &base)
            .map_err(|_| Issue::Changed)?;
        if snapshot(group) != self.base {
            return Err(Issue::Changed);
        }
        let operation = if undo {
            let inverse = history.undo(&self.nonce).map_err(|_| Issue::Changed)?;
            if inverse.original() != Some(next.as_str()) {
                return Err(Issue::Changed);
            }
            Operation::Undo
        } else {
            Operation::Save
        };
        let original = self.base.encode().map_err(|_| Issue::Invalid)?;
        let prepared = history
            .prepare(operation, &self.nonce, Some(&original))
            .map_err(|_| Issue::ReadOnly)?;
        let req = LiveRequest {
            group,
            base,
            desired: desired.clone(),
            operation,
            nonce: self.nonce.clone(),
        };
        let installed = submit(req, (!undo).then_some(next)).await?;
        if desired != installed || snapshot(group) != self.desired {
            return Err(Issue::Unverified);
        }
        dir.verify().map_err(|_| Issue::Unverified)?;
        prepared.complete(&installed).map_err(|_| Issue::Unverified)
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
        PkexecError::CommandFailed { code: 2, .. } => Issue::Unsupported,
        _ => Issue::Unverified,
    }
}

#[cfg(test)]
#[path = "current_tests.rs"]
mod tests;
