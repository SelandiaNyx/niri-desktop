//! Shared installation identity for raw text files and portable settings.
//! Resolve one user-owned installation link. A new link to the same checkout
//! starts a separate undo history. The root may be on its own filesystem,
//! but a bind mount or additional symlink must never supply a member.

use super::{Snapshot, Tree, invalid, read, stale};
use niridesk_config::proof;
use std::{
    io,
    path::{Component, Path, PathBuf},
};

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Installation {
    source: PathBuf,
    root: PathBuf,
    stamp: String,
}

impl Installation {
    pub(crate) fn open(config: &Path) -> io::Result<Self> {
        let (root, stamp) = Tree::installation(config)?;
        Ok(Self {
            source: config.to_owned(),
            root,
            stamp,
        })
    }
    pub(crate) fn config(&self) -> &Path {
        &self.source
    }
    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    pub(crate) fn key(&self, id: &str, path: &Path) -> String {
        proof::scope_key(&format!("{id}/{}", self.stamp), path)
    }

    pub(crate) fn verify(&self) -> io::Result<()> {
        if Self::open(&self.source)? != *self {
            return Err(stale());
        }
        Ok(())
    }

    /// Use the same parent and leaf checks as a captured include. The
    /// adjacent terminal palette is TOML, so the KDL-only name parser does
    /// not apply. Only normal components under the fixed root are accepted.
    pub(crate) fn member(&self, path: &Path, limit: usize) -> io::Result<Option<Snapshot>> {
        let name = path.strip_prefix(&self.root).map_err(|_| invalid())?;
        if name.file_name().is_none()
            || name
                .components()
                .any(|part| !matches!(part, Component::Normal(_)))
        {
            return Err(invalid());
        }
        self.verify()?;
        let result = read(&self.root, name)?;
        if result.as_ref().is_some_and(|s| s.data.len() > limit) {
            return Err(invalid());
        }
        self.verify()?;
        Ok(result)
    }
}
