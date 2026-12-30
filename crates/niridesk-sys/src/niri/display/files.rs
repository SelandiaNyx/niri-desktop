//! Guard the Niri installation across the Studio form, child process, live
//! preview, publication and compensation. One owned top-level installation
//! link is allowed. The display trial holds the root lock until verification.
//! All I/O is confined to the worker or the short-lived preview process.

mod history;
mod transaction;
use history::History;

use std::fs::File;
use std::io::{self, ErrorKind};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use super::document::{self, MAX_BYTES, Rules};
use super::fallback::Fallback;
use super::model::{Checked, DisplayContext, DisplayError as Error};
use super::plan::{Outputs, Plan, Targets};
use crate::{
    fs_safe::{resolve_xdg_dir_strict, transaction::Snapshot},
    managed_file::{DirectoryLock, Image, anchored, open_dir, same_dir},
    niri::includes::{self, Tree},
};
use niridesk_config::proof;
use ring::digest::{Context, SHA256};

const BASE: &str = "config.kdl";
const FILE: &str = "display-settings.kdl";
const MANUAL: &str = "monitor.kdl";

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

fn image(raw: &Snapshot) -> Checked<Image> {
    let text = std::str::from_utf8(&raw.data)
        .map_err(|_| Error::Configuration)?
        .to_owned();
    let image = Image {
        text,
        mode: raw.stamp.mode,
    };
    image.validate(MAX_BYTES).map_err(storage)?;
    Ok(image)
}

fn read(root: &Path, name: &str) -> Checked<Option<Snapshot>> {
    includes::read(root, Path::new(name)).map_err(storage)
}

fn directory(file: &File) -> Checked<(u64, u64)> {
    let meta = file.metadata().map_err(storage)?;
    Ok((meta.dev(), meta.ino()))
}

pub(super) struct Store {
    paths: Paths,
    canonical: PathBuf,
    installation: String,
    root: File,
    directory: (u64, u64),
    config: Snapshot,
    fallback: Fallback,
    manual: Option<Snapshot>,
    conf: Option<File>,
    conf_id: Option<(u64, u64)>,
    target: Option<Snapshot>,
    history: Checked<History>,
    pub original: Option<Image>,
    lease: Option<DirectoryLock>,
}

impl Store {
    pub fn open(paths: Paths, exclusive: bool) -> Checked<Self> {
        let (canonical, installation) =
            Tree::installation(&paths.niri.join(BASE)).map_err(storage)?;
        let root = open_dir(&canonical).map_err(storage)?;
        let lease = if exclusive {
            Some(DirectoryLock::acquire(root.try_clone().map_err(storage)?).map_err(storage)?)
        } else {
            None
        };
        let directory = directory(&root)?;
        let config = read(&canonical, BASE)?.ok_or(Error::Configuration)?;
        let fallback = Fallback::load(&root, &image(&config)?.text)?;
        let manual = if let Some(expected) = &fallback.manual {
            let raw = read(&canonical, MANUAL)?.ok_or(Error::Conflict)?;
            if &image(&raw)? != expected {
                return Err(Error::Conflict);
            }
            Some(raw)
        } else {
            None
        };
        let conf = optional_dir(&anchored(&root).join("conf"))?;
        let conf_id = conf.as_ref().map(self::directory).transpose()?;
        let target = if conf.is_some() {
            read(&canonical, document::DISPLAY_FILE)?
        } else {
            None
        };
        let original = target.as_ref().map(image).transpose()?;
        // A damaged history must not hide the observed display topology.
        // Writers still refuse to touch it before issuing any live action.
        let history = History::read(&paths.state, directory);
        let store = Self {
            paths,
            canonical,
            installation,
            root,
            directory,
            config,
            fallback,
            manual,
            conf,
            conf_id,
            target,
            history,
            original,
            lease,
        };
        store.verify_files(store.target.as_ref())?;
        if exclusive {
            store.history()?;
        }
        Ok(store)
    }

    fn history(&self) -> Checked<&History> {
        self.history.as_ref().map_err(|e| *e)
    }

    /// A form is short-lived. It binds both clocks and inode identities of
    /// every observed file and the undo slot, including optional absence.
    pub fn revision(&self) -> [u8; 32] {
        let mut hash = Context::new(&SHA256);
        hash.update(self.installation.as_bytes());
        for (name, file) in [
            (BASE, Some(&self.config)),
            (MANUAL, self.manual.as_ref()),
            (FILE, self.target.as_ref()),
        ] {
            hash.update(proof::version(name, file).as_bytes());
        }
        if let Some((dev, ino)) = self.conf_id {
            hash.update(&dev.to_le_bytes());
            hash.update(&ino.to_le_bytes());
        }
        if let Ok(history) = &self.history {
            history.bind(&mut hash);
        }
        let mut result = [0; 32];
        result.copy_from_slice(hash.finish().as_ref());
        result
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
        let can_undo = self.undo(outputs, &targets).is_ok();
        Ok(DisplayContext {
            targets,
            revision: self.revision(),
            can_undo,
        })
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
        self.verify_files(self.target.as_ref())?;
        self.history()?.verify(self)
    }

    fn verify_root(&self) -> Checked<()> {
        let (canonical, key) =
            Tree::installation(&self.paths.niri.join(BASE)).map_err(|_| Error::Conflict)?;
        if self.canonical != canonical
            || self.installation != key
            || !same_dir(&self.root, &canonical).map_err(storage)?
        {
            return Err(Error::Conflict);
        }
        let path = anchored(&self.root).join("conf");
        if let Some(conf) = &self.conf {
            if !same_dir(conf, &path).map_err(storage)? || self.conf_id != Some(directory(conf)?) {
                return Err(Error::Conflict);
            }
        } else if optional_dir(&path)?.is_some() {
            return Err(Error::Conflict);
        }
        Ok(())
    }

    fn verify_files(&self, expected: Option<&Snapshot>) -> Checked<()> {
        self.verify_root()?;
        if read(&self.canonical, BASE)?.as_ref() != Some(&self.config)
            || !self.fallback.unchanged(&self.root)?
            || self.manual.is_some() && read(&self.canonical, MANUAL)? != self.manual
            || self.conf.is_some()
                && read(&self.canonical, document::DISPLAY_FILE)?.as_ref() != expected
            || self.conf.is_none() && expected.is_some()
        {
            return Err(Error::Conflict);
        }
        self.verify_root()
    }
}
