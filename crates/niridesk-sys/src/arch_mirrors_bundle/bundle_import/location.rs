//! Filesystem identities for an untrusted archive and for each typed target.
//! A review owns bytes and a directory identity, never authority to follow a
//! path again blindly. Only JSON preferences may be newly created.

use super::super::{
    MAX_BUNDLE_ARCHIVE_BYTES, PortableBundleRoots as Roots, PortableScope as Scope, profile::LIMIT,
};
use crate::{
    fs_safe::{
        effective_uid,
        transaction::{Directory, Snapshot},
    },
    niri::includes::{Installation, Tree},
    preference_document::writable_root,
};
use niridesk_config::proof;
use std::{
    ffi::OsStr,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
};

pub(super) fn stale() -> io::Error {
    ErrorKind::AlreadyExists.into()
}
fn denied() -> io::Error {
    ErrorKind::PermissionDenied.into()
}

#[derive(PartialEq, Eq)]
pub(super) struct Archive {
    path: PathBuf,
    parent: (u64, u64),
    version: String,
}

impl Archive {
    pub(super) fn read(path: &Path) -> io::Result<(Self, Vec<u8>)> {
        let dir = Directory::open(path.parent().ok_or_else(denied)?, effective_uid())?;
        let raw = dir
            .read(
                path.file_name().ok_or_else(denied)?,
                MAX_BUNDLE_ARCHIVE_BYTES as usize,
            )?
            .ok_or(ErrorKind::NotFound)?;
        dir.verify()?;
        let version = proof::version("portable-archive", Some(&raw));
        Ok((
            Self {
                path: path.to_owned(),
                parent: dir.identity()?,
                version,
            },
            raw.data,
        ))
    }

    pub(super) fn check(&self) -> io::Result<()> {
        if Self::read(&self.path)?.0 != *self {
            return Err(stale());
        }
        Ok(())
    }
}

#[derive(PartialEq, Eq)]
pub(super) struct Anchor {
    base: PathBuf,
    path: PathBuf,
    id: (u64, u64),
}

impl Anchor {
    pub(super) fn new(path: &Path, absent: bool) -> io::Result<Self> {
        let mut cursor = path;
        for _ in 0..=32 {
            match Directory::open(cursor, effective_uid()) {
                Ok(dir) => {
                    return Ok(Self {
                        base: cursor.to_owned(),
                        path: path.to_owned(),
                        id: dir.identity()?,
                    });
                }
                Err(e) if absent && e.kind() == ErrorKind::NotFound => {
                    cursor = cursor.parent().ok_or_else(denied)?;
                }
                Err(e) => return Err(e),
            }
        }
        Err(denied())
    }
    pub(super) fn open(&self, create: bool) -> io::Result<Directory> {
        if Self::new(&self.path, true)? != *self {
            return Err(stale());
        }
        let dir = if create && self.absent() {
            writable_root(&self.path, effective_uid())?
        } else {
            Directory::open(&self.path, effective_uid())?
        };
        if Directory::open(&self.base, effective_uid())?.identity()? != self.id {
            return Err(stale());
        }
        Ok(dir)
    }
    fn absent(&self) -> bool {
        self.path != self.base
    }
}

pub(super) struct Target {
    pub scope: Scope,
    pub before: Option<Snapshot>,
    pub key: String,
    pub version: String,
    pub parent: Anchor,
    pub tree: Option<Tree>,
    // Only a direct link for the user's niri profile is permitted. Bind the
    // selected profile even for the TOML next to the KDL theme.
    profile: Option<Installation>,
}

impl Target {
    pub(super) fn read(roots: &Roots, scope: Scope) -> io::Result<Self> {
        let possible = scope.legacy();
        let mut profile = None;
        let path = if let Some(rel) = possible.strip_prefix("niri/") {
            let config = roots.niri_dir.join("config.kdl");
            let installation = Installation::open(&config)?;
            let path = installation.root().join(rel);
            profile = Some(installation);
            path
        } else if let Some(rel) = possible.strip_prefix("config/") {
            roots.xdg_config_dir.join(rel)
        } else {
            roots
                .state_dir
                .join(possible.strip_prefix("state/").ok_or_else(denied)?)
        };
        let parent = Anchor::new(
            path.parent().ok_or_else(denied)?,
            possible.starts_with("state/"),
        )?;
        let before = if parent.absent() {
            None
        } else {
            let dir = parent.open(false)?;
            let image = match &profile {
                Some(profile) => profile.member(&path, LIMIT)?,
                None => dir.read(path.file_name().ok_or_else(denied)?, LIMIT)?,
            };
            dir.verify()?;
            image
        };
        let key = match &profile {
            Some(profile) => profile.key(scope.archive(), &path),
            None => proof::scope_key(scope.archive(), &path),
        };
        let version = proof::version(&key, before.as_ref());
        Ok(Self {
            scope,
            before,
            key,
            version,
            parent,
            profile,
            tree: None,
        })
    }
    pub(super) fn name(&self) -> io::Result<&'static OsStr> {
        Path::new(self.scope.legacy())
            .file_name()
            .ok_or_else(denied)
    }
    pub(super) fn text(&self) -> io::Result<Option<&str>> {
        self.before
            .as_ref()
            .map(|s| std::str::from_utf8(&s.data).map_err(|_| denied()))
            .transpose()
    }
    pub(super) fn bind_tree(&mut self) -> io::Result<()> {
        if let Some(rel) = self.scope.kdl_path() {
            let profile = self.profile.as_ref().ok_or_else(denied)?;
            profile.verify()?;
            let tree = Tree::capture(
                profile.config(),
                Path::new(rel),
                self.before.as_ref().ok_or_else(denied)?,
            )?;
            if tree.canonical() != profile.root() {
                return Err(stale());
            }
            self.tree = Some(tree);
        }
        Ok(())
    }
    pub(super) fn verify(&self, dir: &Directory, image: Option<&Snapshot>) -> io::Result<()> {
        if let Some(profile) = &self.profile
            && profile
                .member(&self.parent.path.join(self.name()?), LIMIT)?
                .as_ref()
                != image
        {
            return Err(stale());
        }
        if let Some(tree) = &self.tree {
            tree.verify(Some((
                Path::new(self.scope.kdl_path().ok_or_else(denied)?),
                image.ok_or_else(denied)?,
            )))?;
        }
        if dir.read(self.name()?, LIMIT)?.as_ref() != image {
            return Err(stale());
        }
        dir.verify()
    }
}
