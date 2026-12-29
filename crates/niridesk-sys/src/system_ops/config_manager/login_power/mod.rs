//! Typed power-key and lid policy review. File precedence is independent
//! from the live login manager and its inhibitors. The dedicated document
//! cannot be obtained from bulk catalog, raw editor or archive discovery.

mod runtime;
#[cfg(test)]
mod tests;

use super::{
    ConfigCatalogEntry, ConfigCategory, ConfigDocument, ConfigFilesManager, ConfigSyntaxKind,
    SystemOpsError, catalog,
};
use crate::fs_safe::{self, transaction::Snapshot};
use niridesk_config::{
    SystemTarget,
    login_power::{self, Context, Issue, Settings},
    proof::Operation,
};
use std::{
    io::{self, ErrorKind},
    path::Path,
};

pub use niridesk_config::login_power::{Action, Key, PATH};
pub use runtime::{Inhibitors, Loaded, Runtime, running};

const TARGET: SystemTarget = SystemTarget::LoginPower;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Problem {
    Unavailable,
    Unsafe,
    Ambiguous,
    Private,
    Unsupported,
    Overridden,
    NoChange,
    Changed,
    Cancelled,
    HelperUnavailable,
    Unconfirmed,
    Failed,
}

impl From<Issue> for Problem {
    fn from(issue: Issue) -> Self {
        match issue {
            Issue::Private => Self::Private,
            Issue::Ambiguous => Self::Ambiguous,
            Issue::Unsupported => Self::Unsupported,
            Issue::Overridden => Self::Overridden,
            Issue::InvalidChange => Self::NoChange,
        }
    }
}

impl From<SystemOpsError> for Problem {
    fn from(error: SystemOpsError) -> Self {
        use SystemOpsError as E;
        match error {
            E::Io(e) if e.kind() == ErrorKind::NotFound => Self::Unavailable,
            E::Io(e) if e.kind() == ErrorKind::AlreadyExists => Self::Changed,
            E::Io(e) if e.kind() == ErrorKind::TimedOut => Self::Unconfirmed,
            E::Io(e) => e
                .get_ref()
                .and_then(|inner| inner.downcast_ref::<Issue>())
                .copied()
                .map_or(Self::Unsafe, Self::from),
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
        files
            .etc_dir
            .join("systemd/logind.conf.d/50-niridesk-power.conf"),
        false,
        true,
        "电源键与合盖",
        "Power key and lid",
        "全局预设，保存不重载登录服务。",
        "Global policy. Saving does not reload the login manager.",
    )
}

#[derive(Clone)]
pub struct Review {
    file: ConfigDocument,
    context: Context,
    local: Settings,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Selection {
    Set(Key, Action),
    Undo,
}

/// No file contents leave the review. The preview distinguishes removing
/// our field from deleting a file created by the last verified transaction.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Change {
    pub key: Key,
    pub local_before: Option<Action>,
    pub local_after: Option<Action>,
    pub configured_before: Option<Action>,
    pub configured_after: Option<Action>,
    pub create: bool,
    pub remove: bool,
}

impl Review {
    fn from_file(file: ConfigDocument) -> Result<Self, Problem> {
        let context = file.0.login.clone().ok_or(Problem::Unsafe)?;
        let local = login_power::inspect(file.content())?;
        Ok(Self {
            file,
            context,
            local,
        })
    }

    pub fn has_files(&self) -> bool {
        self.file.exists() || self.context.has_peers()
    }

    pub fn configured(&self, key: Key) -> Option<Action> {
        self.context.configured(self.local, key)
    }

    pub fn editable(&self, key: Key) -> Result<(), Problem> {
        if self.file.entry().read_only {
            return Err(Problem::Unsafe);
        }
        self.context.editable(self.local, key).map_err(Into::into)
    }

    fn desired(&self, selection: Selection) -> Result<(Change, Option<String>), Problem> {
        let before = self.file.content();
        let (op, after) = match selection {
            Selection::Set(key, action) => {
                self.editable(key)?;
                if self.configured(key) == Some(action) {
                    return Err(Problem::NoChange);
                }
                (
                    Operation::Save,
                    Some(login_power::render(before, key, action)?),
                )
            }
            Selection::Undo => (
                Operation::Undo,
                self.file
                    .undo_text()
                    .ok_or(Problem::NoChange)?
                    .map(str::to_owned),
            ),
        };
        let key = self.context.check(before, after.as_deref(), op)?;
        let next = login_power::inspect(after.as_deref())?;
        Ok((
            Change {
                key,
                local_before: self.local.get(key),
                local_after: next.get(key),
                configured_before: self.configured(key),
                configured_after: self.context.configured(next, key),
                create: before.is_none(),
                remove: after.is_none(),
            },
            after,
        ))
    }

    pub fn preview(&self, selection: Selection) -> Result<Change, Problem> {
        self.desired(selection).map(|(change, _)| change)
    }
}

impl ConfigFilesManager {
    pub(super) fn login_sources(&self, image: Option<&Snapshot>) -> io::Result<Context> {
        if self.etc_dir.file_name() != Some("etc".as_ref()) {
            return Err(ErrorKind::PermissionDenied.into());
        }
        let root = self.etc_dir.parent().ok_or(ErrorKind::PermissionDenied)?;
        let (uid, gid) = if self.etc_dir == Path::new("/etc") {
            (0, 0)
        } else {
            (
                fs_safe::effective_uid(),
                rustix::process::getegid().as_raw(),
            )
        };
        Context::inspect(root, uid, gid, image)
    }

    pub fn review_login_power(&self) -> Result<Review, Problem> {
        Review::from_file(self.open_reviewed(TARGET.id())?)
    }

    pub async fn apply_login_power(
        &self,
        view: &Review,
        selection: Selection,
    ) -> Result<Review, Problem> {
        view.file.check(&self.open_reviewed(TARGET.id())?)?;
        let (_, desired) = view.desired(selection)?;
        // The administrator independently checks the same precedence and
        // exact change after authorization, and once more before committing.
        if self.etc_dir != Path::new("/etc") {
            return Err(Problem::Unsafe);
        }
        let installed = match selection {
            Selection::Undo => self.undo_document(&view.file).await?,
            Selection::Set(_, _) => {
                self.save_document(&view.file, desired.as_deref().ok_or(Problem::Unsafe)?)
                    .await?
            }
        };
        Review::from_file(installed)
    }
}
