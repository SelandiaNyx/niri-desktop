//! One shared Snapper wall-clock schedule. A typed review opens only the
//! reserved fragment, outside raw configuration catalogs. Applying it never
//! reloads systemd, starts a disabled timer or modifies any volume's policy.

use super::{
    ConfigCatalogEntry, ConfigCategory, ConfigDocument, ConfigFilesManager, ConfigSyntaxKind,
    SystemOpsError, catalog,
};
use crate::fs_safe::{self, transaction::Snapshot};
use niridesk_config::{
    SystemTarget,
    snapper_time::{self, Context},
};
use std::{
    io::{self, ErrorKind},
    path::Path,
    time::{Duration, Instant},
};

pub use niridesk_config::snapper_time::{PATH, Schedule, Weekday};

const TARGET: SystemTarget = SystemTarget::SnapperTimeline;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Problem {
    Unavailable,
    Conflict,
    Invalid,
    NoChange,
    Changed,
    MissingHelper,
    Cancelled,
    Denied,
    Unconfirmed,
}

impl From<SystemOpsError> for Problem {
    fn from(error: SystemOpsError) -> Self {
        use SystemOpsError as E;
        match error {
            E::Io(e) if e.kind() == ErrorKind::AlreadyExists => Self::Changed,
            E::Io(e) if e.kind() == ErrorKind::NotFound => Self::Unavailable,
            E::Io(e) if e.kind() == ErrorKind::TimedOut => Self::Unconfirmed,
            E::PermissionDenied(msg) if msg == "config-authorization-cancelled" => Self::Cancelled,
            E::PermissionDenied(msg) if msg == "config-helper-unavailable" => Self::MissingHelper,
            E::PermissionDenied(msg) if msg == "config-authentication-failed" => Self::Denied,
            E::CommandFailed(_) => Self::Unconfirmed,
            _ => Self::Conflict,
        }
    }
}

pub(super) fn entry(files: &ConfigFilesManager) -> ConfigCatalogEntry {
    catalog::mk_entry(
        TARGET.id(),
        ConfigCategory::ReadOnlySystemEtc,
        ConfigSyntaxKind::IniOrConf,
        files.etc_dir.join(PATH.trim_start_matches("/etc/")),
        false,
        true,
        "系统快照时间",
        "System snapshot schedule",
        "所有参与自动快照的子卷共用此计划。",
        "All participating subvolumes share this schedule.",
    )
}

pub struct Review {
    file: ConfigDocument,
    saved: Schedule,
    helper: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Selection {
    Set(Schedule),
    Undo,
}

pub struct Plan {
    file: ConfigDocument,
    selection: Selection,
    before: Schedule,
    after: Schedule,
    reviewed: Instant,
}

impl Plan {
    pub fn before(&self) -> Schedule {
        self.before
    }
    pub fn after(&self) -> Schedule {
        self.after
    }
    pub fn is_undo(&self) -> bool {
        self.selection == Selection::Undo
    }
}

impl Review {
    fn new(file: ConfigDocument, helper: bool) -> Result<Self, Problem> {
        let saved = snapper_time::inspect(file.content()).ok_or(Problem::Conflict)?;
        if file.entry().read_only || !file.entry().requires_polkit {
            return Err(Problem::Conflict);
        }
        Ok(Self {
            file,
            saved,
            helper,
        })
    }
    pub fn saved(&self) -> Schedule {
        self.saved
    }
    pub fn has_helper(&self) -> bool {
        self.helper
    }
    pub fn can_undo(&self) -> bool {
        self.file.can_undo()
    }
    pub fn preview(&self, selection: Selection) -> Result<Plan, Problem> {
        let after = match selection {
            Selection::Set(choice) => {
                choice.render().ok_or(Problem::Invalid)?;
                choice
            }
            Selection::Undo => {
                let value = self.file.undo_text().ok_or(Problem::NoChange)?;
                snapper_time::inspect(value).ok_or(Problem::Conflict)?
            }
        };
        if self.saved == after {
            return Err(Problem::NoChange);
        }
        Ok(Plan {
            file: self.file.clone(),
            selection,
            before: self.saved,
            after,
            reviewed: Instant::now(),
        })
    }
}

impl ConfigFilesManager {
    pub(super) fn snapper_sources(&self, image: Option<&Snapshot>) -> io::Result<Context> {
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

    /// Read-only, no daemon activation. A missing helper still permits
    /// previewing the supported schedules on a compatible installation.
    pub fn review_snapper_time(&self) -> Result<Review, Problem> {
        Review::new(
            self.open_reviewed(TARGET.id())?,
            self.etc_dir == Path::new("/etc") && crate::polkit::config_helper_available(),
        )
    }

    pub async fn apply_snapper_time(&self, plan: Plan) -> Result<Review, Problem> {
        let fresh = self.review_snapper_time()?;
        if plan.reviewed.elapsed() > Duration::from_secs(120)
            || !fresh.file.same_revision(&plan.file)
            || fresh.preview(plan.selection)?.after != plan.after
        {
            return Err(Problem::Changed);
        }
        if !fresh.has_helper() || self.etc_dir != Path::new("/etc") {
            return Err(Problem::MissingHelper);
        }
        let installed = match plan.selection {
            Selection::Undo => self.undo_document(&plan.file).await?,
            Selection::Set(choice) => {
                self.save_document(&plan.file, &choice.render().ok_or(Problem::Invalid)?)
                    .await?
            }
        };
        let result = Review::new(installed, crate::polkit::config_helper_available())
            .map_err(|_| Problem::Unconfirmed)?;
        if result.saved() != plan.after || result.can_undo() == plan.is_undo() {
            return Err(Problem::Unconfirmed);
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests;
