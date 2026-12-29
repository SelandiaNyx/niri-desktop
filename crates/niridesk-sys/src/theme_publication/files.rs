//! Pinned roots for one resource and its separate private state. Never follow
//! a symlink. A receipt-verified Niri link is resolved to the separately
//! opened, pinned theme directory by the deployment module.

use super::{Issue, LIMIT, Location, Target, deployment::Link};
use crate::fs_safe::{
    effective_uid, resolve_xdg_dir_strict,
    transaction::{Directory, Snapshot},
};
use std::{
    ffi::OsStr,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
};

#[derive(Clone)]
pub(super) struct Roots {
    pub state: PathBuf,
    pub config: PathBuf,
    pub data: PathBuf,
    pub home_config: Option<PathBuf>,
}

pub(super) type Identity = (u64, u64);
pub(super) struct Resource {
    pub link: Option<Link>,
    pub path: PathBuf,
    pub parent: Option<Identity>,
    pub image: Option<Snapshot>,
}

fn open(path: &Path, create: bool) -> io::Result<Option<Directory>> {
    let uid = effective_uid();
    let mut absent = Vec::new();
    let mut cursor = path;
    let mut dir = loop {
        match Directory::open(cursor, uid) {
            Ok(dir) => break dir,
            Err(e) if e.kind() == ErrorKind::NotFound && !create => return Ok(None),
            Err(e) if e.kind() == ErrorKind::NotFound && absent.len() < 32 => {
                absent.push(cursor.file_name().ok_or(ErrorKind::InvalidInput)?);
                cursor = cursor.parent().ok_or(ErrorKind::InvalidInput)?;
            }
            Err(e) => return Err(e),
        }
    };
    for name in absent.into_iter().rev() {
        dir = dir.child(name, true, true)?;
    }
    Ok(Some(dir))
}

impl Roots {
    pub fn current() -> io::Result<Self> {
        Ok(Self {
            state: resolve_xdg_dir_strict("XDG_STATE_HOME", ".local/state")?.join("niridesk"),
            config: resolve_xdg_dir_strict("XDG_CONFIG_HOME", ".config")?,
            data: resolve_xdg_dir_strict("XDG_DATA_HOME", ".local/share")?,
            home_config: crate::fs_safe::resolve_home_dir_trusted()
                .ok()
                .map(|p| p.join(".config")),
        })
    }

    fn anchor(&self, target: Target) -> &Path {
        match target.location() {
            Location::Config => &self.config,
            Location::Data => &self.data,
        }
    }

    pub fn parent(
        &self,
        target: Target,
        create: bool,
        expected: Option<&Link>,
    ) -> Result<Option<Directory>, Issue> {
        if Link::read(self, target)?.as_ref() != expected {
            return Err(Issue::Changed);
        }
        if let Some(link) = expected {
            return link.directory().map(Some);
        }
        let root = self.anchor(target);
        let Some(mut dir) = open(root, create)? else {
            return Ok(None);
        };
        let parent = Path::new(target.relative())
            .parent()
            .ok_or(Issue::UnsafeFile)?;
        for name in parent.iter() {
            match dir.child(name, create, false) {
                Ok(child) => dir = child,
                Err(e) if !create && e.kind() == ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(e.into()),
            }
        }
        dir.verify()?;
        Ok(Some(dir))
    }

    pub fn resource(&self, target: Target) -> Result<Resource, Issue> {
        let link = Link::read(self, target)?;
        let path = match &link {
            Some(l) => l.resource(target)?,
            None => self.anchor(target).join(target.relative()),
        };
        let Some(dir) = self.parent(target, false, link.as_ref())? else {
            return Ok(Resource {
                link,
                path,
                parent: None,
                image: None,
            });
        };
        let image = dir.read(path.file_name().ok_or(Issue::UnsafeFile)?, LIMIT)?;
        if image
            .as_ref()
            .is_some_and(|s| s.stamp.mode & 0o311 != 0o200)
        {
            return Err(Issue::UnsafeFile);
        }
        dir.verify()?;
        if link.is_some() && image.is_none() {
            return Err(Issue::LinkedNiri);
        }
        Ok(Resource {
            link,
            path,
            parent: Some(dir.identity()?),
            image,
        })
    }

    pub fn records(&self, target: Target, create: bool) -> io::Result<Option<Directory>> {
        let Some(mut dir) = open(&self.state, create)? else {
            return Ok(None);
        };
        for name in ["theme-publications", &target.record()] {
            match dir.child(OsStr::new(name), create, true) {
                Ok(child) => dir = child,
                Err(e) if !create && e.kind() == ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(e),
            }
        }
        Ok(Some(dir))
    }
}

impl Resource {
    pub fn text(&self) -> Result<Option<&str>, Issue> {
        let Some(snapshot) = self.image.as_ref() else {
            return Ok(None);
        };
        let text = std::str::from_utf8(&snapshot.data).map_err(|_| Issue::Custom)?;
        super::patch::safe(text)?;
        Ok(Some(text))
    }
}
