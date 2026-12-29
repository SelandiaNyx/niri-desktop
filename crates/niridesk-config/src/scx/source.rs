//! Bind the exact public policy, its consumer and eligible program identities.
//! Verification is repeated after authorization and on both sides of the
//! atomic exchange. A Loader file at the other local path blocks either edit.

use super::{Backend, Issue, LIMIT, Scheduler, document, inspect, unit};
use crate::{
    proof::{self, Operation},
    unit_paths::checked_dir,
};
use niridesk_fs::transaction::{Directory, Snapshot};
use std::{
    fs,
    io::{self, ErrorKind},
    os::unix::fs::MetadataExt,
    path::Path,
};

pub(super) fn invalid(issue: Issue) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, issue)
}

pub(super) fn optional<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(item) => Ok(Some(item)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

pub(super) fn public_file(base: &Directory, gid: u32, path: &Path) -> io::Result<Snapshot> {
    let stamp = base.public_stamp(path, gid, LIMIT)?;
    let mut dir = base.reopen()?;
    for part in path.parent().ok_or(ErrorKind::InvalidInput)?.iter() {
        dir = dir.child(part, false, false)?;
    }
    let name = path.file_name().ok_or(ErrorKind::InvalidInput)?;
    let image = dir.read(name, LIMIT)?.ok_or(ErrorKind::AlreadyExists)?;
    if image.stamp != stamp || base.public_stamp(path, gid, LIMIT)? != stamp {
        return Err(ErrorKind::AlreadyExists.into());
    }
    dir.verify()?;
    base.verify()?;
    Ok(image)
}

fn relative(backend: Backend) -> io::Result<&'static Path> {
    Path::new(backend.target().path())
        .strip_prefix("/etc")
        .map_err(|_| invalid(Issue::Format))
}

pub fn read_public(etc: &Directory, gid: u32, backend: Backend) -> io::Result<Snapshot> {
    let image = public_file(etc, gid, relative(backend)?)?;
    let text = std::str::from_utf8(&image.data).map_err(|_| invalid(Issue::Format))?;
    inspect(backend, text).map_err(invalid)?;
    Ok(image)
}

fn has_shadow(root: &Path, uid: u32, name: &str) -> io::Result<bool> {
    for dir in ["usr/local/sbin", "usr/local/bin", "usr/sbin", "sbin", "bin"] {
        let base = root.join(dir);
        let Some(meta) = optional(fs::symlink_metadata(&base))? else {
            continue;
        };
        if meta.is_symlink() && meta.uid() == uid {
            let link = fs::read_link(&base)?;
            if matches!(
                (dir, link.to_str()),
                ("sbin" | "bin", Some("usr/bin" | "/usr/bin"))
                    | ("usr/sbin", Some("bin" | "/usr/bin"))
                    | ("usr/local/sbin", Some("bin" | "/usr/local/bin"))
            ) {
                continue;
            }
            return Ok(true);
        }
        let directory = checked_dir(root, dir, uid)?;
        if optional(fs::symlink_metadata(base.join(name)))?.is_some() {
            return Ok(true);
        }
        directory.verify()?;
    }
    Ok(false)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Context {
    backend: Backend,
    installation: String,
    available: Vec<Scheduler>,
}

impl Context {
    pub fn inspect(
        root: &Path,
        uid: u32,
        gid: u32,
        backend: Backend,
        image: &Snapshot,
    ) -> io::Result<Self> {
        let etc = checked_dir(root, "etc", uid)?;
        if read_public(&etc, gid, backend)? != *image {
            return Err(ErrorKind::AlreadyExists.into());
        }
        let peer = match backend {
            Backend::Loader => Some(Backend::Legacy),
            Backend::Legacy => Some(Backend::Loader),
            Backend::Service => None,
        };
        if let Some(peer) = peer
            && optional(etc.public_stamp(relative(peer)?, gid, LIMIT))?.is_some()
        {
            return Err(invalid(Issue::MultipleFiles));
        }
        let mut installation = unit::installation(root, uid, gid, backend)?;
        let mut available = Vec::new();
        for scheduler in Scheduler::ALL {
            let name = scheduler.name();
            // Unrelated inaccessible binaries must not invalidate a valid
            // pair. A missing or ambiguous member can never be selected.
            if let Ok(binary) = unit::binary(root, uid, gid, name)
                && matches!(has_shadow(root, uid, name), Ok(false))
            {
                installation.push('/');
                installation.push_str(&binary);
                available.push(scheduler);
            }
        }
        let text = std::str::from_utf8(&image.data).map_err(|_| invalid(Issue::Format))?;
        if available.is_empty()
            || inspect(backend, text)
                .map_err(invalid)?
                .is_some_and(|name| !available.contains(&name))
        {
            return Err(invalid(Issue::Program));
        }
        etc.verify()?;
        Ok(Self {
            backend,
            installation,
            available,
        })
    }

    pub fn available(&self) -> &[Scheduler] {
        &self.available
    }

    pub fn version(&self, file: &Snapshot) -> String {
        let digest = proof::version(self.backend.target().id(), Some(file));
        proof::content(&format!("sched-ext-v1/{digest}"), Some(&self.installation))
    }

    pub fn check(
        &self,
        before: Option<&str>,
        after: Option<&str>,
        operation: Operation,
    ) -> Result<(), Issue> {
        let (Some(a), Some(b)) = (before, after) else {
            return Err(Issue::InvalidChange);
        };
        for text in [a, b] {
            if inspect(self.backend, text)?.is_some_and(|s| !self.available.contains(&s)) {
                return Err(Issue::Program);
            }
        }
        let allowed = match operation {
            Operation::Save => document::forward(self.backend, a, b),
            Operation::Undo => document::forward(self.backend, b, a),
        };
        allowed.then_some(()).ok_or(Issue::InvalidChange)
    }
}
