//! Reviewed preferences for screen-recorder.json. Only Studio's five
//! recording controls are mutable. Preserve any configured folder and every
//! unknown member verbatim. Never start a recording or trigger a chooser here.

use super::{Document, File, fields};
use crate::capture::{RecordTarget, ScreenRecorderConfig as Config};
use ring::digest::{SHA256, digest};
use std::io::{self, ErrorKind};
use std::path::{Component, Path};

#[cfg(test)]
mod tests;

// Keep a recording comfortably within the read budget of the installed
// controller. This is deliberately narrower than other preferences.
const LIMIT: usize = 64 * 1024;
pub(super) const FIELDS: &[&str] = &[
    "target",
    "fps",
    "codec",
    "include_desktop_audio",
    "include_microphone",
    "output_dir",
];

fn checked(config: &Config) -> bool {
    if let RecordTarget::Output(name) = &config.target
        && !Config::valid_output(name)
    {
        return false;
    }
    config.output_dir.is_absolute()
        && config
            .output_dir
            .to_str()
            .is_some_and(|name| name.len() <= 4096 && !name.chars().any(char::is_control))
        && !config
            .output_dir
            .components()
            .any(|part| part == Component::ParentDir)
}

pub(super) fn decode(text: &str) -> io::Result<Config> {
    if text.len() > LIMIT {
        return Err(ErrorKind::FileTooLarge.into());
    }
    let known = fields::known(File::Recording, text)?;
    let config: Config = serde_json::from_str(&known).map_err(|_| ErrorKind::InvalidData)?;
    if !checked(&config) {
        return Err(ErrorKind::InvalidData.into());
    }
    Ok(config)
}

#[derive(Clone)]
pub struct RecordingDocument {
    current: Document,
    config: Config,
    undo: Option<Config>,
}

impl RecordingDocument {
    // Use exactly the same parser for a desktop shortcut and the Studio form.
    // A stricter editor alone could make an invalid file behave differently
    // depending on which launch path the user chose.
    pub(crate) fn parse(bytes: &[u8]) -> io::Result<Config> {
        decode(std::str::from_utf8(bytes).map_err(|_| ErrorKind::InvalidData)?)
    }

    pub fn open_default() -> io::Result<Self> {
        Self::open_in(&crate::state_root_dir())
    }

    pub fn open_in(root: &Path) -> io::Result<Self> {
        Self::from_document(Document::open_in(root, File::Recording)?)
    }

    fn from_document(current: Document) -> io::Result<Self> {
        // An actual empty object is invalid. Defaults are appropriate only
        // when no file existed, including after reversing the first save.
        let config = if current.snapshot.is_none() {
            Config::default()
        } else {
            decode(current.raw())?
        };
        let undo = current
            .undo
            .as_ref()
            .and_then(|receipt| match receipt.original() {
                None => Some(Config::default()),
                Some(raw) => {
                    let previous = decode(raw).ok()?;
                    (previous.output_dir.as_os_str() == config.output_dir.as_os_str())
                        .then_some(previous)
                }
            });
        Ok(Self {
            current,
            config,
            undo,
        })
    }

    pub fn values(&self) -> &Config {
        &self.config
    }

    pub fn undo_preview(&self) -> Option<&Config> {
        self.undo.as_ref()
    }

    pub fn exists(&self) -> bool {
        self.current.snapshot.is_some()
    }

    pub fn save(&self, selected: &Config) -> io::Result<Self> {
        // A location is needed when creating the first profile. Subsequently
        // even a stale in-memory destination cannot overwrite a hand edit.
        if selected.output_dir.as_os_str() != self.config.output_dir.as_os_str()
            || !checked(selected)
        {
            return Err(ErrorKind::InvalidInput.into());
        }
        if self.exists() && *selected == self.config {
            self.current.check_current()?;
            return Ok(self.clone());
        }
        let mut changes = vec![
            ("target", serde_json::to_string(&selected.target)?),
            ("fps", serde_json::to_string(&selected.fps)?),
            ("codec", serde_json::to_string(&selected.codec)?),
            (
                "include_desktop_audio",
                selected.include_desktop_audio.to_string(),
            ),
            (
                "include_microphone",
                selected.include_microphone.to_string(),
            ),
        ];
        if !self.exists() {
            changes.push(("output_dir", serde_json::to_string(&selected.output_dir)?));
        }
        let proposed = fields::render(File::Recording, self.current.raw(), &changes)?;
        if decode(&proposed)? != *selected {
            return Err(ErrorKind::InvalidData.into());
        }
        Self::from_document(self.current.patch(&changes)?)
    }

    /// The daemon compares this exact content fingerprint before launch and
    /// only passes the settings it just decoded to the controller. Publishing
    /// the settings never grants permission to start, stop or replay a job.
    pub fn start_revision(&self) -> io::Result<[u8; 32]> {
        let snapshot = self.current.snapshot.as_ref().ok_or(ErrorKind::NotFound)?;
        self.current.check_current()?;
        let mut revision = [0; 32];
        revision.copy_from_slice(digest(&SHA256, &snapshot.data).as_ref());
        Ok(revision)
    }

    pub fn undo(&self) -> io::Result<Self> {
        self.undo_preview().ok_or(ErrorKind::NotFound)?;
        Self::from_document(self.current.undo()?)
    }
}
