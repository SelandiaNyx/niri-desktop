//! Pin exactly the files involved in a package configuration transaction.
//! Mirror edits bind their consumer. Settings edits bind the sole recognized
//! included list. A direct configuration without Include never opens a peer.
//! Neither the editor nor the administrator may follow arbitrary paths.

use std::{io, path::Path};

use super::{Layout, MirrorIssue, options, repositories};
use crate::{SystemTarget, proof};
use niridesk_fs::transaction::{Directory, Snapshot, Stamp};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceIssue {
    Mirror(MirrorIssue),
    Options(options::Issue),
}

#[derive(Clone, PartialEq, Eq)]
pub struct PackageSource {
    target: SystemTarget,
    peer: Option<String>,
    repositories: Vec<String>,
}

fn relative(target: SystemTarget) -> io::Result<&'static Path> {
    if !target.is_package() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Path::new(target.path())
        .strip_prefix("/etc")
        .map_err(|_| io::ErrorKind::InvalidInput.into())
}

/// Opaque marker used to distinguish privacy refusal from a missing
/// or inaccessible file. Neither Display nor Debug carries input text.
#[derive(Debug)]
pub struct PrivateFields;
impl std::fmt::Display for PrivateFields {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str("private package fields")
    }
}
impl std::error::Error for PrivateFields {}

/// Probe presence without opening a private or special file for reading.
pub fn public_stamp(etc: &Directory, gid: u32, target: SystemTarget) -> io::Result<Stamp> {
    etc.public_stamp(relative(target)?, gid, target.limit())
}

/// With a pinned /etc and a registry ID, reject aliases, private files or a
/// changed inode before returning any bytes. Resolve parent ownership through
/// Directory::child as well as checking mount boundaries with openat2.
pub fn read_public(etc: &Directory, gid: u32, target: SystemTarget) -> io::Result<Snapshot> {
    let path = relative(target)?;
    let before = public_stamp(etc, gid, target)?;
    let mut parent = etc.reopen()?;
    let invalid = || io::Error::from(io::ErrorKind::InvalidInput);
    for part in path.parent().ok_or_else(invalid)?.iter() {
        parent = parent.child(part, false, false)?;
    }
    let file = parent
        .read(path.file_name().ok_or_else(invalid)?, target.limit())?
        .ok_or(io::ErrorKind::NotFound)?;
    parent.verify()?;
    if file.stamp != before || public_stamp(etc, gid, target)? != before {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    etc.verify()?;
    let text = std::str::from_utf8(&file.data).map_err(|_| io::ErrorKind::InvalidData)?;
    if super::has_private_fields(text) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            PrivateFields,
        ));
    }
    Ok(file)
}

impl PackageSource {
    /// Non-package targets retain their original proof domain. For either
    /// package target a missing primary is an explicit read-only state.
    pub fn inspect(
        target: SystemTarget,
        etc: &Directory,
        gid: u32,
        file: Option<&Snapshot>,
    ) -> Option<Result<Self, SourceIssue>> {
        match target {
            SystemTarget::Mirrorlist => Some(
                file.ok_or(MirrorIssue::Missing)
                    .and_then(|file| Self::mirrors(etc, gid, file))
                    .map_err(SourceIssue::Mirror),
            ),
            SystemTarget::PacmanOptions => Some(
                file.ok_or(options::Issue::Missing)
                    .and_then(|file| Self::settings(etc, gid, file))
                    .map_err(SourceIssue::Options),
            ),
            _ => None,
        }
    }

    pub fn mirrors(etc: &Directory, gid: u32, mirror: &Snapshot) -> Result<Self, MirrorIssue> {
        use MirrorIssue::{UnsafeFile, UnsupportedConfig, UnsupportedList};
        let target = SystemTarget::Mirrorlist;
        let content = std::str::from_utf8(&mirror.data).map_err(|_| UnsupportedList)?;
        if super::has_private_fields(content) {
            return Err(UnsafeFile);
        }
        let config = read_public(etc, gid, SystemTarget::PacmanOptions).map_err(|_| UnsafeFile)?;
        let active =
            repositories(std::str::from_utf8(&config.data).map_err(|_| UnsupportedConfig)?)?;
        let list = Layout::parse(content);
        if let Some(issue) = list.issue() {
            return Err(issue);
        }
        if public_stamp(etc, gid, target).map_err(|_| UnsafeFile)? != mirror.stamp {
            return Err(UnsafeFile);
        }
        Ok(Self {
            target,
            peer: Some(proof::version("pacman/mirror-consumer", Some(&config))),
            repositories: active,
        })
    }

    fn settings(etc: &Directory, gid: u32, config: &Snapshot) -> Result<Self, options::Issue> {
        use options::Issue::{UnsafeFile, UnsafeInclude, UnsupportedConfig};
        let target = SystemTarget::PacmanOptions;
        let options =
            options::parse(std::str::from_utf8(&config.data).map_err(|_| UnsupportedConfig)?)?;
        let peer = if options.uses_mirrors() {
            let mirror =
                read_public(etc, gid, SystemTarget::Mirrorlist).map_err(|_| UnsafeInclude)?;
            let layout =
                Layout::parse(std::str::from_utf8(&mirror.data).map_err(|_| UnsafeInclude)?);
            // A recognized HTTP-only list is still a known Include. These
            // two settings neither activate servers nor edit this file.
            // An empty, nested or otherwise ambiguous list is inert.
            if !matches!(layout.issue(), None | Some(MirrorIssue::NoActiveHttps))
                || !layout.servers().iter().any(|s| s.enabled)
            {
                return Err(UnsafeInclude);
            }
            Some(proof::version("pacman/settings-include", Some(&mirror)))
        } else {
            None
        };
        if public_stamp(etc, gid, target).map_err(|_| UnsafeFile)? != config.stamp {
            return Err(UnsafeFile);
        }
        etc.verify().map_err(|_| UnsafeFile)?;
        Ok(Self {
            target,
            peer,
            repositories: Vec::new(),
        })
    }

    pub fn repositories(&self) -> &[String] {
        &self.repositories
    }
    pub fn has_peer(&self) -> bool {
        self.peer.is_some()
    }
    pub fn version(&self, image: &Snapshot) -> String {
        // Do not hash the primary into the peer. The post-publication
        // readback must see the same peer but a new primary inode.
        let scope = self.target.id();
        match &self.peer {
            Some(peer) => proof::version(&format!("{scope}/{peer}"), Some(image)),
            None => proof::version(scope, Some(image)),
        }
    }
}
