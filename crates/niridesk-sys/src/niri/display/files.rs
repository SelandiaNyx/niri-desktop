//! User-only storage for Niri display previews. Resolve the XDG root once,
//! allow a dotfile-manager link at niri/ and pin the actual directory. Never
//! follow links for conf/, the display file, or the private undo record.
//! All methods are blocking and called on a worker or the independent helper.

use std::fs::{self, File};
use std::io::{self, ErrorKind};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};

use ring::digest::{Context, SHA256};
use serde::{Deserialize, Serialize};

use super::document::{self, MAX_BYTES, Rules};
use super::fallback::Fallback;
use super::model::{Checked, DisplayContext, DisplayEdit, DisplayError as Error};
use super::plan::{Outputs, Plan, Targets};
use crate::fs_safe::{ensure_owned_private_dir, resolve_xdg_dir_strict};
use crate::managed_file::{DirectoryLock, Image, anchored, open_dir, replace, same_dir};

const BASE: &str = "config.kdl";
const FILE: &str = "display-settings.kdl";
const RECORD_LIMIT: usize = 8 * 1024 * 1024;
const RECORD_VERSION: u8 = 1;

#[derive(Debug, Clone)]
pub(super) struct Paths {
    pub niri: PathBuf,
    pub state: PathBuf,
}

impl Paths {
    pub fn discover() -> Checked<Self> {
        let config =
            resolve_xdg_dir_strict("XDG_CONFIG_HOME", ".config").map_err(|_| Error::Storage)?;
        let state =
            resolve_xdg_dir_strict("XDG_STATE_HOME", ".local/state").map_err(|_| Error::Storage)?;
        Ok(Self {
            niri: config.join("niri"),
            state: state.join("niridesk/display"),
        })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Snapshot {
    version: u8,
    directory: (u64, u64),
    reference: [u8; 32],
    pub before: Option<Image>,
    pub after: Option<Image>,
    pub edits: Vec<DisplayEdit>,
    can_undo: bool,
}

fn storage(e: io::Error) -> Error {
    match e.kind() {
        ErrorKind::WouldBlock => Error::Busy,
        ErrorKind::AlreadyExists => Error::Conflict,
        _ => Error::Storage,
    }
}

fn optional_dir(path: &Path) -> Checked<Option<File>> {
    match open_dir(path) {
        Ok(dir) => Ok(Some(dir)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(storage(e)),
    }
}

fn read_config(root: &File) -> Checked<Image> {
    Image::read(&anchored(root).join(BASE), MAX_BYTES)
        .map_err(storage)?
        .ok_or(Error::Configuration)
}

/// Retain the last good undo until the file watcher's effects have been
/// observed. If a reload fails, both the settings and their undo slot must
/// go back together. A newer user edit to either file takes precedence.
pub(super) struct RecordWrite {
    state: File,
    name: String,
    previous: Option<Image>,
    written: Option<Image>,
}

impl RecordWrite {
    fn restore(self) -> Checked<()> {
        replace(
            &self.state,
            &self.name,
            RECORD_LIMIT,
            &self.written,
            &self.previous,
        )
        .map_err(|_| Error::RecoveryIncomplete)
    }
}

pub(super) struct Store {
    paths: Paths,
    root: File,
    directory: (u64, u64),
    config: Image,
    fallback: Fallback,
    conf: Option<File>,
    pub original: Option<Image>,
    // Keep the lock all the way through rollback or final readback.
    _lease: Option<DirectoryLock>,
}

impl Store {
    pub fn open(paths: Paths, exclusive: bool) -> Checked<Self> {
        let canonical = fs::canonicalize(&paths.niri).map_err(storage)?;
        let root = open_dir(&canonical).map_err(storage)?;
        let lease = if exclusive {
            Some(DirectoryLock::acquire(root.try_clone().map_err(storage)?).map_err(storage)?)
        } else {
            None
        };
        let meta = root.metadata().map_err(storage)?;
        let directory = (meta.dev(), meta.ino());
        let config = read_config(&root)?;
        let fallback = Fallback::load(&root, &config.text)?;
        let conf = optional_dir(&anchored(&root).join("conf"))?;
        let original = match &conf {
            Some(dir) => Image::read(&anchored(dir).join(FILE), MAX_BYTES).map_err(storage)?,
            None => None,
        };
        Ok(Self {
            paths,
            root,
            directory,
            config,
            fallback,
            conf,
            original,
            _lease: lease,
        })
    }

    pub fn revision(&self) -> [u8; 32] {
        self.revision_for(self.original.as_ref())
    }

    fn revision_for(&self, settings: Option<&Image>) -> [u8; 32] {
        let mut context = Context::new(&SHA256);
        context.update(&self.directory.0.to_le_bytes());
        context.update(&self.directory.1.to_le_bytes());
        for entry in [Some(&self.config), self.fallback.manual.as_ref(), settings] {
            context.update(&[u8::from(entry.is_some())]);
            let Some(image) = entry else {
                continue;
            };
            context.update(&image.mode.to_le_bytes());
            context.update(&image.text.len().to_le_bytes());
            context.update(image.text.as_bytes());
        }
        let mut revision = [0; 32];
        revision.copy_from_slice(context.finish().as_ref());
        revision
    }

    fn text(&self) -> &str {
        self.original.as_ref().map_or("", |i| &i.text)
    }

    pub fn targets(&self, outputs: &Outputs) -> Checked<Targets> {
        let source = self.fallback.seed(self.text(), outputs, None)?;
        Rules::parse(&source)?.targets(outputs)
    }
    pub fn merge(&self, plan: &Plan) -> Checked<String> {
        let source = self.fallback.seed(self.text(), &plan.outputs, Some(plan))?;
        super::patch::merge(&source, plan)
    }

    pub fn context(&self, outputs: &Outputs) -> Checked<DisplayContext> {
        let targets = self.targets(outputs)?;
        let can_undo = self.undo().is_ok_and(|snapshot| {
            super::plan::Plan::new(outputs.clone(), targets.clone(), snapshot.edits).is_ok()
        });
        Ok(DisplayContext {
            targets,
            revision: self.revision(),
            can_undo,
        })
    }

    fn record_name(&self) -> String {
        let (dev, ino) = self.directory;
        format!("undo-{dev:x}-{ino:x}.json")
    }

    pub fn undo(&self) -> Checked<Snapshot> {
        let state = optional_dir(&self.paths.state)?.ok_or(Error::NoUndo)?;
        if state.metadata().map_err(storage)?.mode() & 0o077 != 0 {
            return Err(Error::NoUndo);
        }
        let record = Image::read(&anchored(&state).join(self.record_name()), RECORD_LIMIT)
            .map_err(storage)?
            .ok_or(Error::NoUndo)?;
        if record.mode != 0o600 {
            return Err(Error::NoUndo);
        }
        let snapshot: Snapshot = serde_json::from_str(&record.text).map_err(|_| Error::NoUndo)?;
        if snapshot.version != RECORD_VERSION
            || snapshot.directory != self.directory
            || snapshot.reference != self.revision()
            || !snapshot.can_undo
            || snapshot.after != self.original
            || snapshot.edits.is_empty()
        {
            return Err(Error::NoUndo);
        }
        if let Some(image) = &snapshot.before {
            image.validate(MAX_BYTES).map_err(storage)?;
            Rules::parse(&image.text)?;
        }
        Ok(snapshot)
    }

    pub fn desired(&self, text: String) -> Option<Image> {
        Some(Image {
            text,
            mode: self.original.as_ref().map_or(0o600, |image| image.mode),
        })
    }

    pub fn root_path(&self) -> PathBuf {
        anchored(&self.root).join(BASE)
    }

    pub fn target_path(&self) -> PathBuf {
        anchored(&self.root).join(document::DISPLAY_FILE)
    }

    pub fn unchanged(&self) -> Checked<()> {
        self.check_image(&self.original)
    }

    fn check_image(&self, expected: &Option<Image>) -> Checked<()> {
        let root = fs::canonicalize(&self.paths.niri).map_err(storage)?;
        if !same_dir(&self.root, &root).map_err(storage)?
            || read_config(&self.root)? != self.config
            || !self.fallback.unchanged(&self.root)?
        {
            return Err(Error::Conflict);
        }
        let path = anchored(&self.root).join("conf");
        if let Some(dir) = &self.conf {
            if !same_dir(dir, &path).map_err(storage)?
                || Image::read(&anchored(dir).join(FILE), MAX_BYTES).map_err(storage)? != *expected
            {
                return Err(Error::Conflict);
            }
        } else if expected.is_some() || optional_dir(&path)?.is_some() {
            return Err(Error::Conflict);
        }
        Ok(())
    }

    /// Called after validation, explicit confirmation and a fresh output
    /// readback. Record both versions before any live configuration write.
    pub fn save(
        &mut self,
        desired: &Option<Image>,
        edits: Vec<DisplayEdit>,
        undo: bool,
    ) -> Checked<RecordWrite> {
        if self._lease.is_none() {
            return Err(Error::Busy);
        }
        self.unchanged()?;
        let snapshot = Snapshot {
            version: RECORD_VERSION,
            directory: self.directory,
            reference: self.revision_for(desired.as_ref()),
            before: self.original.clone(),
            after: desired.clone(),
            edits,
            can_undo: !undo,
        };
        let text = serde_json::to_string(&snapshot).map_err(|_| Error::Storage)?;
        if text.len() > RECORD_LIMIT {
            return Err(Error::Storage);
        }
        ensure_owned_private_dir(&self.paths.state).map_err(storage)?;
        let state = open_dir(&self.paths.state).map_err(storage)?;
        let name = self.record_name();
        let previous = Image::read(&anchored(&state).join(&name), RECORD_LIMIT).map_err(storage)?;
        let written = Some(Image { text, mode: 0o600 });
        replace(&state, &name, RECORD_LIMIT, &previous, &written).map_err(storage)?;
        let record = RecordWrite {
            state,
            name,
            previous,
            written,
        };
        if let Err(e) = self.publish(desired) {
            record.restore()?;
            return Err(e);
        }
        Ok(record)
    }

    pub fn check_publication(
        &self,
        installed: &Option<Image>,
        record: &RecordWrite,
    ) -> Checked<()> {
        self.check_image(installed)?;
        if !same_dir(&record.state, &self.paths.state).map_err(storage)?
            || Image::read(&anchored(&record.state).join(&record.name), RECORD_LIMIT)
                .map_err(storage)?
                != record.written
        {
            return Err(Error::Conflict);
        }
        Ok(())
    }

    /// A successful write can trigger Niri's file watcher. If the effective
    /// layout then disagrees, atomically put the previous bytes back, but
    /// never overwrite a concurrent edit or a replacement directory.
    pub fn reverse_publication(
        &self,
        installed: &Option<Image>,
        record: RecordWrite,
    ) -> Checked<()> {
        if installed == &self.original {
            return record.restore();
        }
        let root = fs::canonicalize(&self.paths.niri).map_err(storage)?;
        let dir = self.conf.as_ref().ok_or(Error::Storage)?;
        if !same_dir(&self.root, &root).map_err(storage)?
            || !same_dir(dir, &anchored(&self.root).join("conf")).map_err(storage)?
        {
            return Err(Error::Conflict);
        }
        replace(dir, FILE, MAX_BYTES, installed, &self.original).map_err(storage)?;
        record.restore()
    }

    fn publish(&mut self, desired: &Option<Image>) -> Checked<()> {
        self.unchanged()?;
        if self.original == *desired {
            return Ok(());
        }
        if self.conf.is_none() {
            let path = anchored(&self.root).join("conf");
            fs::DirBuilder::new()
                .mode(0o700)
                .create(&path)
                .map_err(storage)?;
            self.conf = Some(open_dir(&path).map_err(storage)?);
        }
        let conf = self.conf.as_ref().ok_or(Error::Storage)?;
        replace(conf, FILE, MAX_BYTES, &self.original, desired).map_err(storage)?;
        Ok(())
    }
}
