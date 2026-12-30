//! Private temporary directories for diagnostic IPC peers, with a basename
//! budget for Unix-domain socket addresses. Never shorten a live service path
//! into a shared temporary directory. No test relies on a machine-specific UID.

use std::fs;
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::is_safe_base_dir;
use crate::{effective_uid, private_runtime_or_temp_dir};

/// Exclusive 0700 directory for a temporary IPC server. Keep the guard alive
/// through client teardown. Diagnostic sockets can use names up to 32 bytes.
#[derive(Debug)]
pub struct SocketWorkspace(PathBuf);

impl SocketWorkspace {
    pub fn new() -> io::Result<Self> {
        Self::with_room(32)
    }

    pub(crate) fn with_room(reserve: usize) -> io::Result<Self> {
        let uid = effective_uid();
        let provided = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
        let canonical = PathBuf::from(format!("/run/user/{uid}"));
        for base in provided.into_iter().chain([canonical]) {
            if is_safe_base_dir(&base, uid, true)
                && let Ok(dir) = Self::under(&base, reserve)
            {
                return Ok(dir);
            }
        }
        Self::under(&private_runtime_or_temp_dir("")?, reserve)
    }

    fn under(base: &Path, reserve: usize) -> io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let pid = std::process::id();
        for _ in 0..128 {
            let seq = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = base.join(format!("nd-{pid:x}-{seq:x}"));
            // Count encoded bytes (including the slash and trailing NUL).
            // SocketAddr uses the actual platform limit rather than PATH_MAX.
            SocketAddr::from_pathname(path.join("x".repeat(reserve)))?;
            match fs::DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "socket workspace busy",
        ))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// Transfer cleanup to an existing owner that also shuts down a server.
    pub fn into_path(mut self) -> PathBuf {
        std::mem::take(&mut self.0)
    }
}

impl std::ops::Deref for SocketWorkspace {
    type Target = Path;

    fn deref(&self) -> &Self::Target {
        self.path()
    }
}

impl Drop for SocketWorkspace {
    fn drop(&mut self) {
        if !self.0.as_os_str().is_empty() {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;
    use std::os::unix::net::UnixListener;

    #[test]
    fn multiple_exclusive_directories_fit_real_socket_budget_and_clean_up() -> io::Result<()> {
        let first = SocketWorkspace::new()?;
        let second = SocketWorkspace::new()?;
        assert_ne!(first.path(), second.path());
        assert_eq!(fs::metadata(first.path())?.mode() & 0o777, 0o700);
        let path = first.join("x".repeat(32));
        let server = UnixListener::bind(&path)?;
        drop(server);
        drop(first);
        assert!(!path.exists());
        assert!(second.path().exists());
        assert!(SocketWorkspace::under(&second.join("长".repeat(42)), 32).is_err());
        assert!(fs::read_dir(second.path())?.next().is_none());
        Ok(())
    }
}
