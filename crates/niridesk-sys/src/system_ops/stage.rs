//! Per-operation directories for external validators and package tools.
//! Use the application's private XDG root. A file descriptor stays open
//! across each child exec without ever becoming inheritable in the parent.
//! The filesystem crate owns verification, mount boundaries and cleanup.

use crate::fs_safe::{
    effective_uid, private_runtime_or_temp_dir,
    transaction::{Directory, PrivateStage},
};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

// Existing path consumers can keep their display path. It has no cleanup
// authority, even if a caller modifies it or a writer reuses its name.
pub(crate) struct TempStageDir(pub(crate) PathBuf, PrivateStage);

pub(crate) fn create_unique_stage_dir(prefix: &str) -> io::Result<TempStageDir> {
    let base = private_runtime_or_temp_dir("stages")?;
    TempStageDir::create(&base, prefix)
}

impl TempStageDir {
    pub(super) fn create(parent: &Path, prefix: &str) -> io::Result<Self> {
        let stage = Directory::open(parent, effective_uid())?.private_stage(prefix)?;
        Ok(Self(stage.path().to_owned(), stage))
    }

    pub(crate) fn verify(&self) -> io::Result<()> {
        if self.0 != self.1.path() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.1.verify()
    }

    pub(crate) fn directory(&self) -> &Directory {
        self.1.directory()
    }

    pub(crate) fn create_input(&mut self, relative: &Path, bytes: &[u8]) -> io::Result<()> {
        self.1.create_input(relative, bytes)
    }

    pub(crate) fn begin_outputs(&mut self) -> io::Result<()> {
        self.1.begin_outputs()
    }

    pub(crate) fn output_directory(&self, name: &str) -> io::Result<std::fs::File> {
        self.1.output_directory(std::ffi::OsStr::new(name))
    }

    pub(crate) fn seal(&mut self) -> io::Result<()> {
        self.1.seal()
    }

    /// Only for a direct, unprivileged child that needs the working tree.
    /// No descriptor is passed through Polkit or to arbitrary GUI clients.
    pub(crate) fn bind(&self, cmd: &mut Command) -> io::Result<PathBuf> {
        self.verify()?;
        let fd = self.directory().duplicate_private_for_child()?;
        let root = PathBuf::from(format!("/proc/self/fd/{}", fd.as_raw_fd()));
        cmd.current_dir(&root);
        // SAFETY: fd is owned by this command, reserved above stdio before
        // Rust allocates its exec-error pipe. fcntl is async-signal-safe and
        // changes only the child's copy. No allocator or lock after fork.
        unsafe {
            cmd.pre_exec(move || {
                rustix::io::fcntl_setfd(&fd, rustix::io::FdFlags::empty()).map_err(io::Error::from)
            });
        }
        Ok(root)
    }
}

#[cfg(test)]
mod tests;
