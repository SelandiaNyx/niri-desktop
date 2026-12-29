//! Per-application CPU, GPU and launch preferences under the NiriDesk XDG state directory.
//! Each family retains its existing JSON file. Writes touch one application's known fields,
//! validate the result and record a private undo before publishing. Launch-time reads omit
//! invalid records independently. No process control or hardware discovery occurs here.

use std::io;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::apps_and_store::GpuLaunchMode;
use crate::device_tree::AppLaunchProfile;
use crate::system_ops::SystemOpsError;

mod codec;
mod history;

mod store;
#[cfg(test)]
mod tests;

pub(crate) use codec::{diagnostic_gpu_records, load_preferences};
pub(crate) use store::launch_value;
pub use store::{inspect_app_preference, save_app_preference, undo_app_preference};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PreferenceKind {
    Cpu,
    Gpu,
    Launch,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AppPreference {
    /// An empty set means to inherit the scheduler's choice.
    Cpu(Vec<u32>),
    Gpu(GpuLaunchMode),
    Launch(AppLaunchProfile),
}

impl AppPreference {
    pub fn kind(&self) -> PreferenceKind {
        match self {
            Self::Cpu(_) => PreferenceKind::Cpu,
            Self::Gpu(_) => PreferenceKind::Gpu,
            Self::Launch(_) => PreferenceKind::Launch,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UndoStatus {
    Missing,
    Undo,
    Redo,
    /// Another writer edited this record. Never overwrite it during undo.
    Conflict,
    Unreadable,
}

#[derive(Debug, PartialEq, Eq)]
pub struct PreferenceState {
    pub value: AppPreference,
    pub history: UndoStatus,
    /// True only for a completed edit or restoration. No-op edits retain existing history.
    pub changed: bool,
}

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum PreferenceError {
    #[error("invalid application or preference")]
    Invalid,
    #[error("ambiguous or malformed preference data")]
    Malformed,
    #[error("preference size or record count limit reached")]
    TooLarge,
    #[error("application preference changed")]
    Conflict,
    #[error("another writer is updating these preferences")]
    Busy,
    #[error("no saved change for this application")]
    NoUndo,
    #[error("cannot safely access application preferences")]
    Storage,
}

impl From<crate::json_document::Error> for PreferenceError {
    fn from(e: crate::json_document::Error) -> Self {
        match e {
            crate::json_document::Error::Malformed => Self::Malformed,
            crate::json_document::Error::TooLarge => Self::TooLarge,
        }
    }
}

impl From<io::Error> for PreferenceError {
    fn from(e: io::Error) -> Self {
        match e.kind() {
            io::ErrorKind::AlreadyExists => Self::Conflict,
            io::ErrorKind::WouldBlock => Self::Busy,
            _ => Self::Storage,
        }
    }
}

impl From<serde_json::Error> for PreferenceError {
    fn from(_: serde_json::Error) -> Self {
        // Serde diagnostics may contain a literal from custom_env. Do not log those values.
        Self::Malformed
    }
}

impl From<PreferenceError> for SystemOpsError {
    fn from(e: PreferenceError) -> Self {
        Self::Validation(e.to_string())
    }
}
