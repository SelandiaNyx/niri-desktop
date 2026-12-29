//! Per-resource opt-in bookmark. Bind each automatic update to the exact
//! inode and contents accepted by the previous save. The bookmark and the
//! rollback receipt are distinct. Stopping is possible even when the target
//! was removed, became a link or can no longer be rendered.

use super::{
    App, Issue, Target,
    files::{Identity, Roots},
    legacy::Evidence,
};
use crate::fs_safe::transaction::{Directory, Lock, Snapshot};
use niridesk_config::proof;
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsStr,
    io::{self, ErrorKind},
};

const NAME: &str = "selection.json";
const LIMIT: usize = 4096;

#[derive(Clone, Copy, Serialize, Deserialize, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Off,
    Follow,
    Terminal,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Record {
    pub scope: String,
    pub version: String,
    pub mode: Mode,
    pub scale: u64,
    pub undo: Option<(String, String)>,
}

impl Record {
    fn valid(&self) -> bool {
        proof::is_token(&self.scope)
            && proof::is_token(&self.version)
            && (0.5..=4.0).contains(&f64::from_bits(self.scale))
            && self
                .undo
                .as_ref()
                .is_none_or(|(a, b)| proof::is_token(a) && proof::is_token(b))
    }
}

#[derive(Clone)]
pub struct Selection {
    pub(super) roots: Roots,
    pub(super) target: Target,
    pub(super) record: Option<Record>,
    image: Option<Snapshot>,
    parent: Option<Identity>,
    terminal: Option<Evidence>,
}

fn read(dir: &Directory) -> io::Result<Option<Snapshot>> {
    let image = dir.read(OsStr::new(NAME), LIMIT)?;
    if image.as_ref().is_some_and(|s| s.stamp.mode != 0o600) {
        return Err(ErrorKind::PermissionDenied.into());
    }
    Ok(image)
}

impl Selection {
    pub fn open(target: Target) -> Result<Self, Issue> {
        Self::open_in(&Roots::current()?, target)
    }

    pub(super) fn open_in(roots: &Roots, target: Target) -> Result<Self, Issue> {
        let (parent, image) = if let Some(dir) = roots.records(target, false)? {
            (Some(dir.identity()?), read(&dir)?)
        } else {
            (None, None)
        };
        let record: Option<Record> = image
            .as_ref()
            .map(|image| serde_json::from_slice(&image.data))
            .transpose()
            .map_err(|_| Issue::UnsafeRecord)?;
        if record.as_ref().is_some_and(|r| {
            !r.valid() || (r.mode == Mode::Terminal && target.app() != App::Alacritty)
        }) {
            return Err(Issue::UnsafeRecord);
        }
        let terminal = if target.app() == App::Alacritty
            && record.as_ref().is_none_or(|r| r.mode == Mode::Terminal)
        {
            Evidence::read(roots)
        } else {
            None
        };
        Ok(Self {
            roots: roots.clone(),
            target,
            record,
            parent,
            image,
            terminal,
        })
    }

    pub fn target(&self) -> Target {
        self.target
    }

    pub fn follows(&self) -> bool {
        self.mode() != Mode::Off
    }

    pub(super) fn mode(&self) -> Mode {
        match self.record.as_ref().map(|s| s.mode) {
            Some(Mode::Off) => Mode::Off,
            Some(Mode::Follow) => Mode::Follow,
            _ if self.terminal.is_some() => Mode::Terminal,
            _ => Mode::Off,
        }
    }

    pub(super) fn still_current(&self, dir: &Directory) -> io::Result<()> {
        dir.verify()?;
        if self
            .parent
            .is_some_and(|old| Some(old) != dir.identity().ok())
            || read(dir)? != self.image
            || (self.mode() == Mode::Terminal && Evidence::read(&self.roots) != self.terminal)
        {
            return Err(ErrorKind::AlreadyExists.into());
        }
        Ok(())
    }

    pub(super) fn persist(
        &self,
        lock: &Lock<'_>,
        record: &Record,
        commit: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        if !record.valid() {
            return Err(ErrorKind::InvalidData.into());
        }
        let bytes = serde_json::to_vec(record)?;
        lock.replace(
            OsStr::new(NAME),
            LIMIT,
            self.image.as_ref(),
            Some((&bytes, 0o600)),
            |_| commit(),
        )?;
        Ok(())
    }

    /// Stop publication only. Never roll back an intervening manual edit
    /// or change the independent terminal import preference.
    pub fn stop(&self) -> Result<(), Issue> {
        if !self.follows() {
            return Err(Issue::Changed);
        }
        let dir = self
            .roots
            .records(self.target, true)?
            .ok_or(Issue::UnsafeRecord)?;
        let guard = dir.lock()?;
        self.still_current(&dir)?;
        let mut record = self.record.clone().unwrap_or_else(|| {
            let scope = proof::scope_key(
                self.target.relative(),
                &self.roots.config.join(self.target.relative()),
            );
            Record {
                version: proof::version(&scope, None),
                scope,
                mode: Mode::Off,
                scale: 1f64.to_bits(),
                undo: None,
            }
        });
        record.mode = Mode::Off;
        self.persist(&guard, &record, || Ok(()))?;
        if Self::open_in(&self.roots, self.target)?.record != Some(record) {
            return Err(Issue::Unverified);
        }
        Ok(())
    }
}
