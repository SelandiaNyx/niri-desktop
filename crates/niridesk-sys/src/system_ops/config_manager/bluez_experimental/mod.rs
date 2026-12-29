//! Explicit review of the one global BlueZ experimental D-Bus setting.
//! Not exposed through bulk catalog discovery or raw-text writes. Only
//! opaque, revision-bound proposals escape this module. All I/O runs on
//! the caller's worker, and the live daemon is never started or restarted.

mod manager;
use super::{
    ConfigCatalogEntry, ConfigCategory, ConfigDocument, ConfigFilesManager, ConfigSyntaxKind,
    SystemOpsError, catalog,
};
use crate::fs_safe::transaction::Snapshot;
use niridesk_config::{
    SystemTarget,
    bluez::{self, Issue, Service},
};
use std::{io::ErrorKind, path::Path};

pub use niridesk_config::bluez::{PATH, Setting};

const TARGET: SystemTarget = SystemTarget::BluezExperimental;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    Running,
    Stopped,
    Unverified,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Problem {
    MissingFile,
    NoField,
    Ambiguous,
    Private,
    Unsafe,
    Changed,
    Cancelled,
    HelperUnavailable,
    Unconfirmed,
    Failed,
}

impl From<SystemOpsError> for Problem {
    fn from(error: SystemOpsError) -> Self {
        use SystemOpsError as E;
        match error {
            E::Io(error) if error.kind() == ErrorKind::NotFound => Self::MissingFile,
            E::Io(error) if error.kind() == ErrorKind::AlreadyExists => Self::Changed,
            E::Io(error) if error.kind() == ErrorKind::TimedOut => Self::Unconfirmed,
            E::Io(error) => match error.get_ref().and_then(|e| e.downcast_ref::<Issue>()) {
                Some(Issue::Private) => Self::Private,
                Some(Issue::Missing) => Self::NoField,
                Some(Issue::Ambiguous | Issue::Unsupported) => Self::Ambiguous,
                None => Self::Unsafe,
            },
            E::PermissionDenied(code) if code == "config-authorization-cancelled" => {
                Self::Cancelled
            }
            E::PermissionDenied(code) if code == "config-helper-unavailable" => {
                Self::HelperUnavailable
            }
            E::PermissionDenied(_) => Self::Unsafe,
            E::CommandFailed(code) if code == "config-readback-failed" => Self::Unconfirmed,
            _ => Self::Failed,
        }
    }
}

pub(super) fn entry(files: &ConfigFilesManager) -> ConfigCatalogEntry {
    catalog::mk_entry(
        TARGET.id(),
        ConfigCategory::ReadOnlySystemEtc,
        ConfigSyntaxKind::IniOrConf,
        files.etc_dir.join("bluetooth/main.conf"),
        false,
        true,
        "蓝牙实验接口",
        "Experimental Bluetooth interfaces",
        "全局设置，下次服务启动时读取。",
        "Global setting read on the next service start.",
    )
}

#[derive(Clone)]
pub struct Review {
    file: ConfigDocument,
    state: State,
    current: Setting,
    next: Setting,
    undo: Option<Setting>,
    field: String,
    next_field: String,
    undo_field: Option<String>,
}

impl Review {
    pub fn state(&self) -> State {
        self.state
    }
    pub fn current(&self) -> Setting {
        self.current
    }
    pub fn next(&self) -> Setting {
        self.next
    }
    pub fn undo(&self) -> Option<Setting> {
        self.undo
    }

    pub fn line(&self) -> &str {
        &self.field
    }
    pub fn change(&self, undo: bool) -> Option<&str> {
        if undo {
            self.undo_field.as_deref()
        } else {
            Some(&self.next_field)
        }
    }

    fn from_file(file: ConfigDocument, verified: bool) -> Result<Self, Problem> {
        let state = match &file.0.bluetooth {
            Some(service) if verified && !file.entry().read_only => {
                if service.pid.is_some() {
                    State::Running
                } else {
                    State::Stopped
                }
            }
            _ => State::Unverified,
        };
        let current = bluez::inspect(file.text()).map_err(|_| Problem::Unsafe)?;
        let next = match current {
            Setting::Template | Setting::Disabled => Setting::Enabled,
            Setting::Enabled => Setting::Disabled,
        };
        let undo = file
            .undo_text()
            .flatten()
            .and_then(|s| bluez::inspect(s).ok());
        let field = bluez::line(file.text())
            .map_err(|_| Problem::Unsafe)?
            .to_owned();
        let proposed = bluez::render(file.text()).map_err(|_| Problem::Unsafe)?;
        let next_field = bluez::line(&proposed)
            .map_err(|_| Problem::Unsafe)?
            .to_owned();
        let undo_field = file
            .undo_text()
            .flatten()
            .and_then(|s| bluez::line(s).ok())
            .map(str::to_owned);
        Ok(Self {
            file,
            state,
            current,
            next,
            undo,
            field,
            next_field,
            undo_field,
        })
    }
}

pub(super) async fn verified(file: &ConfigDocument) -> bool {
    if let Some(source) = &file.0.bluetooth {
        manager::verified(source).await
    } else {
        false
    }
}

impl ConfigFilesManager {
    pub(super) fn bluetooth_source(&self, file: &Snapshot) -> Option<Service> {
        // A test tree cannot confer any authority over a live system.
        if self.etc_dir != Path::new("/etc") {
            return None;
        }
        Service::current(&file.stamp).ok()
    }

    pub async fn review_bluez_experimental(&self) -> Result<Review, Problem> {
        let file = self.open_reviewed(TARGET.id())?;
        let trusted = verified(&file).await;
        if trusted {
            file.check(&self.open_reviewed(TARGET.id())?)?;
        }
        Review::from_file(file, trusted)
    }

    pub async fn apply_bluez_experimental(
        &self,
        proposal: &Review,
        undo: bool,
    ) -> Result<Review, Problem> {
        if proposal.state == State::Unverified || (undo && proposal.undo.is_none()) {
            return Err(Problem::Unsafe);
        }
        let file = &proposal.file;
        file.check(&self.open_reviewed(TARGET.id())?)?;
        if !verified(file).await {
            return Err(Problem::Changed);
        }
        let after = if undo {
            self.undo_document(file).await?
        } else {
            let desired = bluez::render(file.text()).map_err(|_| Problem::Unsafe)?;
            self.save_document(file, &desired).await?
        };
        let trusted = verified(&after).await;
        Review::from_file(after, trusted)
    }
}

#[cfg(test)]
mod tests;
