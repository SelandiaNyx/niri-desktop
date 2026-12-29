//! Typed reviews for existing sched_ext defaults. The selected file, its
//! consumer and the available executable set are one immutable revision.
//! A failed review never substitutes a new file or a different backend.

use super::{
    ConfigCatalogEntry, ConfigCategory, ConfigDocument, ConfigFilesManager, ConfigSyntaxKind,
    SystemOpsError, catalog,
};
use crate::fs_safe::{self, transaction::Snapshot};
use niridesk_config::{
    proof::Operation,
    scx::{self, Context, Issue},
};
use std::{
    io::{self, ErrorKind},
    path::Path,
};

pub use niridesk_config::scx::{Backend, Scheduler};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Problem {
    Missing,
    VendorOnly,
    Unsafe,
    Private,
    Format,
    MultipleFiles,
    Unit,
    Program,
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
            Issue::Format => Self::Format,
            Issue::InvalidChange => Self::NoChange,
            Issue::MultipleFiles => Self::MultipleFiles,
            Issue::Unit => Self::Unit,
            Issue::Program => Self::Program,
        }
    }
}

impl From<SystemOpsError> for Problem {
    fn from(error: SystemOpsError) -> Self {
        use SystemOpsError as E;
        match error {
            E::Io(e) if e.kind() == ErrorKind::NotFound => Self::Missing,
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

pub(super) fn entry(files: &ConfigFilesManager, backend: Backend) -> ConfigCatalogEntry {
    let target = backend.target();
    catalog::mk_entry(
        target.id(),
        ConfigCategory::ReadOnlySystemEtc,
        if backend == Backend::Service {
            ConfigSyntaxKind::PlainText
        } else {
            ConfigSyntaxKind::Toml
        },
        files
            .etc_dir
            .join(target.path().trim_start_matches("/etc/")),
        false,
        true,
        "调度器预设",
        "Scheduler default",
        "只保存预设，不启动服务。",
        "Save the default without starting the service.",
    )
}

#[derive(Clone)]
pub struct Review {
    file: ConfigDocument,
    context: Context,
    backend: Backend,
    choice: Option<Scheduler>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Selection {
    Set(Scheduler),
    Undo,
}

impl Review {
    fn from_file(backend: Backend, file: ConfigDocument) -> Result<Self, Problem> {
        if file.entry().read_only || file.entry().id != backend.target().id() {
            return Err(Problem::Unsafe);
        }
        let context = file.0.scx.clone().ok_or(Problem::Unsafe)?;
        let choice = scx::inspect(backend, file.text())?;
        Ok(Self {
            file,
            context,
            backend,
            choice,
        })
    }

    pub fn backend(&self) -> Backend {
        self.backend
    }

    pub fn configured(&self) -> Option<Scheduler> {
        self.choice
    }

    pub fn available(&self) -> &[Scheduler] {
        self.context.available()
    }

    fn desired(&self, selection: Selection) -> Result<String, Problem> {
        let (op, after) = match selection {
            Selection::Set(choice) => (
                Operation::Save,
                scx::render(self.backend, self.file.text(), choice)?,
            ),
            Selection::Undo => (
                Operation::Undo,
                self.file
                    .undo_text()
                    .flatten()
                    .ok_or(Problem::NoChange)?
                    .to_owned(),
            ),
        };
        self.context.check(self.file.content(), Some(&after), op)?;
        Ok(after)
    }

    /// Names alone are suitable to display. Never expose user comments,
    /// the XML, an environment line or any program arguments to a widget.
    pub fn preview(&self, selection: Selection) -> Result<Option<Scheduler>, Problem> {
        Ok(scx::inspect(self.backend, &self.desired(selection)?)?)
    }
}

impl ConfigFilesManager {
    fn scx_root(&self) -> io::Result<(&Path, u32, u32)> {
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
        Ok((root, uid, gid))
    }

    pub(super) fn scx_sources(&self, backend: Backend, image: &Snapshot) -> io::Result<Context> {
        let (root, uid, gid) = self.scx_root()?;
        Context::inspect(root, uid, gid, backend, image)
    }

    fn scx_review(&self, backend: Backend) -> Result<Review, Problem> {
        Review::from_file(backend, self.open_reviewed(backend.target().id())?)
    }

    pub fn review_scx_service(&self) -> Result<Review, Problem> {
        self.scx_review(Backend::Service)
    }

    pub fn review_scx_loader(&self) -> Result<Review, Problem> {
        // The second path is only eligible if the first is truly absent.
        // Errors (including symlinks) may never select a lower priority file.
        match self.scx_review(Backend::Loader) {
            Err(Problem::Missing) => {}
            other => return other,
        }
        match self.scx_review(Backend::Legacy) {
            Err(Problem::Missing) => {}
            other => return other,
        }
        let (root, uid, gid) = self.scx_root().map_err(|_| Problem::Unsafe)?;
        Err(if scx::vendor_loader(root, uid, gid) {
            Problem::VendorOnly
        } else {
            Problem::Missing
        })
    }

    pub async fn apply_scx(&self, view: &Review, selection: Selection) -> Result<Review, Problem> {
        let reviewed = self
            .open_reviewed(view.backend.target().id())
            .map_err(|_| Problem::Changed)?;
        view.file.check(&reviewed)?;
        let desired = view.desired(selection)?;
        if self.etc_dir != Path::new("/etc") {
            return Err(Problem::Unsafe);
        }
        let installed = match selection {
            Selection::Undo => self.undo_document(&view.file).await?,
            Selection::Set(_) => self.save_document(&view.file, &desired).await?,
        };
        if installed.text() != desired {
            return Err(Problem::Unconfirmed);
        }
        Review::from_file(view.backend, installed)
    }
}

#[cfg(test)]
mod tests;
