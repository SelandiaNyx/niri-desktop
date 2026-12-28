//! Owner-only Unix sockets for Shell, Stage and wallpaper services. Prepare
//! permissions before publication and never overwrite a concurrent replacement.
//! Linux AF_UNIX connects use nonblocking descriptors. Filesystem work belongs
//! on the calling daemon or a worker, never on the GTK main thread.

use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rustix::fs::{RenameFlags, renameat_with};
use rustix::net::{AddressFamily, SocketAddrUnix, SocketFlags, SocketType, connect, socket_with};

use crate::effective_uid;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BindPolicy {
    /// No removal under any circumstance, even for abandoned sockets.
    CreateNew,
    /// Replace an owned socket only after a definite ECONNREFUSED.
    RecoverStale,
}

#[derive(Debug)]
pub struct BoundSocket {
    pub listener: UnixListener,
    pub publication: SocketPublication,
}

/// Ownership cannot be reconstructed by looking at the public path later.
/// Pin both inodes until shutdown, even if the parent is renamed or the socket
/// is unlinked. This also prevents the filesystem from recycling our inode.
#[derive(Debug)]
pub struct SocketPublication {
    parent: File,
    node: File,
    path: PathBuf,
}

impl SocketPublication {
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Only remove the socket published by this bind. Unknown files and
    /// listeners installed by a new instance remain in place.
    pub fn remove_if_owned(&self) -> io::Result<()> {
        let Some(name) = self.path.file_name() else {
            return Ok(());
        };
        let meta = self.node.metadata()?;
        let expected = (meta.dev(), meta.ino());
        let path = fd_path(&self.parent).join(name);
        if !is_owned_socket(&path, expected) {
            return Ok(());
        }
        Stage::create(&self.parent)?.retire(&self.parent, name, expected)
    }
}

fn is_owned_socket(path: &Path, expected: (u64, u64)) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| {
        m.file_type().is_socket() && m.uid() == effective_uid() && (m.dev(), m.ino()) == expected
    })
}

fn pin_node(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_PATH | libc::O_NOFOLLOW)
        .open(path)
}

fn directory(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_PATH | libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)
}

fn fd_path(file: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()))
}

fn active() -> io::Error {
    io::Error::new(
        io::ErrorKind::AddrInUse,
        "another instance is already listening",
    )
}

fn inspect(path: &Path, on_live: impl FnOnce(&mut UnixStream)) -> io::Result<Option<(u64, u64)>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if meta.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "refusing a socket symlink",
        ));
    }
    if !meta.file_type().is_socket() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "refusing a non-socket path",
        ));
    }
    if meta.uid() != effective_uid() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "socket belongs to another user",
        ));
    }
    // A synchronous UnixStream::connect may wait forever on a full backlog.
    // EAGAIN/EINPROGRESS mean busy, never stale. All other errors fail closed.
    let fd = socket_with(
        AddressFamily::UNIX,
        SocketType::STREAM,
        SocketFlags::NONBLOCK | SocketFlags::CLOEXEC,
        None,
    )?;
    let addr = SocketAddrUnix::new(path)?;
    match connect(&fd, &addr) {
        Ok(()) => {
            on_live(&mut UnixStream::from(fd));
            Err(active())
        }
        Err(rustix::io::Errno::CONNREFUSED) => Ok(Some((meta.dev(), meta.ino()))),
        Err(rustix::io::Errno::AGAIN | rustix::io::Errno::INPROGRESS) => Err(active()),
        Err(e) => Err(e.into()),
    }
}

struct Stage {
    dir: File,
    path: PathBuf,
}

impl Stage {
    fn create(parent: &File) -> io::Result<Self> {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let base = fd_path(parent);
        let pid = std::process::id();
        for _ in 0..64 {
            let seq = SEQ.fetch_add(1, Ordering::Relaxed);
            let path = base.join(format!(".nd-b-{pid:x}-{seq:x}"));
            match fs::DirBuilder::new().mode(0o700).create(&path) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
                Ok(()) => {}
            }
            let dir = directory(&path).inspect_err(|_| {
                let _ = fs::remove_dir(&path);
            })?;
            let stage = Self { dir, path };
            let meta = stage.dir.metadata()?;
            if meta.uid() != effective_uid() || meta.mode() & 0o077 != 0 {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "invalid socket staging directory",
                ));
            }
            return Ok(stage);
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "socket staging busy",
        ))
    }

    fn retire(&self, parent: &File, name: &OsStr, expected: (u64, u64)) -> io::Result<()> {
        // A guard check followed by unlink(path) still races another bind.
        // Move the candidate into our 0700 directory and check *that* node
        // before deletion. Restore a changed name with no replacement.
        if !is_owned_socket(&fd_path(parent).join(name), expected) {
            return Err(active());
        }
        renameat_with(parent, name, &self.dir, "old", RenameFlags::NOREPLACE)?;
        let previous = fd_path(&self.dir).join("old");
        if !is_owned_socket(&previous, expected) {
            renameat_with(&self.dir, "old", parent, name, RenameFlags::NOREPLACE)?;
            return Err(active());
        }
        fs::remove_file(previous)
    }

    fn publish(
        &self,
        parent: &File,
        name: &OsStr,
        stale: Option<(u64, u64)>,
    ) -> io::Result<(UnixListener, File)> {
        // Bind via the open directory handle. The staging filename never has
        // to fit alongside a long parent in sockaddr_un.sun_path.
        let private = fd_path(&self.dir);
        let staged = private.join("s");
        let listener = UnixListener::bind(&staged)?;
        listener.set_nonblocking(true)?;
        fs::set_permissions(&staged, fs::Permissions::from_mode(0o600))?;
        let node = pin_node(&staged)?;
        let meta = node.metadata()?;
        if !meta.file_type().is_socket()
            || meta.uid() != effective_uid()
            || meta.mode() & 0o777 != 0o600
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "invalid staged socket",
            ));
        }
        if let Some(old) = stale {
            self.retire(parent, name, old)?;
        }
        renameat_with(&self.dir, "s", parent, name, RenameFlags::NOREPLACE)?;
        Ok((listener, node))
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        let _ = fs::remove_file(fd_path(&self.dir).join("s"));
        // If a restoration failed, keep the displaced object rather than
        // deleting arbitrary data. Only an empty staging directory is removed.
        let _ = fs::remove_dir(&self.path);
    }
}

/// Publish a nonblocking listener without changing umask or following a
/// symlink at the target. The optional on-live callback may send a protocol
/// ping via the nonblocking stream, but must not wait for a response.
pub fn bind_owner_socket(
    path: &Path,
    policy: BindPolicy,
    on_live: impl FnOnce(&mut UnixStream),
) -> io::Result<BoundSocket> {
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "empty socket name"))?;
    // Validate the final public address before creating or moving anything.
    SocketAddr::from_pathname(path)?;
    let base = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(base)?;
    let parent = directory(base)?;
    let parent_meta = parent.metadata()?;
    if parent_meta.mode() & 0o022 != 0 && parent_meta.mode() & 0o1000 == 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "writable socket directory lacks sticky protection",
        ));
    }
    let stale = match policy {
        BindPolicy::RecoverStale => inspect(path, on_live)?,
        BindPolicy::CreateNew => None,
    };
    let (listener, node) = Stage::create(&parent)?.publish(&parent, name, stale)?;
    Ok(BoundSocket {
        listener,
        publication: SocketPublication {
            parent,
            node,
            path: path.to_owned(),
        },
    })
}

#[cfg(test)]
mod tests;
