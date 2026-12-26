//! Safe owner-only Unix-domain socket listener binding for `niridesk-shell` IPC.
//!
//! Creates missing parent directories with `0o700` permissions, validates existing paths via
//! `symlink_metadata`, refuses to clobber symlinks, non-socket files, other-UID sockets, or
//! active daemons, removes genuinely stale sockets only on `ConnectionRefused`, and guarantees
//! `0o600` permissions (staging inside a `0o700` sibling directory when parent is non-private).
//! Does NOT own client RPC calls (`client.rs`) or the accept/dispatch loop (`server.rs`).
//! Safety invariants: never follows symlinks when inspecting an existing socket path, bounds
//! liveness probes with a timeout, never unlinks a socket on `EACCES`/timeout/non-`ConnectionRefused`
//! failures, and avoids any `bind()` -> `chmod(0o600)` race window on shared directories.

use std::fs;
use std::io;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tokio::net::{UnixListener, UnixStream};

use crate::current_uid;
use crate::framing::IpcError;

const STALE_SOCKET_PROBE_TIMEOUT: Duration = Duration::from_millis(500);
static BIND_STAGE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Bind a Unix domain socket at `path` with `0o600` owner-only permissions,
/// safely removing any stale leftover socket file only when `connect` gets `ConnectionRefused`.
pub async fn bind_unix_listener(path: impl AsRef<Path>) -> Result<UnixListener, IpcError> {
    let own_uid = current_uid();
    let path = path.as_ref().to_path_buf();
    let parent_dir = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    };
    if parent_dir != Path::new(".") {
        let to_create = parent_dir.clone();
        tokio::task::spawn_blocking(move || {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&to_create)
        })
        .await
        .map_err(|e| IpcError::Io(io::Error::other(e.to_string())))??;
    }

    match tokio::fs::symlink_metadata(&path).await {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(IpcError::Io(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("refusing to follow symlink at {}", path.display()),
                )));
            }
            if !meta.file_type().is_socket() {
                return Err(IpcError::Io(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("refusing to overwrite non-socket file at {}", path.display()),
                )));
            }
            if meta.uid() != own_uid {
                return Err(IpcError::Io(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!(
                        "refusing to probe or remove socket owned by another UID at {}",
                        path.display()
                    ),
                )));
            }
            match tokio::time::timeout(STALE_SOCKET_PROBE_TIMEOUT, UnixStream::connect(&path))
                .await
            {
                Ok(Ok(_)) | Err(_) => {
                    return Err(IpcError::Io(io::Error::new(
                        io::ErrorKind::AddrInUse,
                        format!(
                            "active NiriDesk IPC daemon already listening on {}",
                            path.display()
                        ),
                    )));
                }
                Ok(Err(err)) if err.kind() == io::ErrorKind::ConnectionRefused => {
                    if let Err(rm_err) = tokio::fs::remove_file(&path).await
                        && rm_err.kind() != io::ErrorKind::NotFound
                    {
                        return Err(IpcError::Io(rm_err));
                    }
                }
                Ok(Err(err)) => {
                    return Err(IpcError::Io(err));
                }
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(IpcError::Io(err)),
    }

    let parent_meta = tokio::fs::metadata(&parent_dir).await?;
    let parent_is_private = parent_meta.uid() == own_uid && (parent_meta.mode() & 0o077) == 0;
    if parent_is_private {
        let listener = UnixListener::bind(&path)?;
        tokio::fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).await?;
        return Ok(listener);
    }

    // Shared parent dir (e.g. custom `--socket /tmp/custom.sock`): bind inside a fresh `0o700`
    // sibling directory, apply `0o600`, then atomically rename into `path` so no other local user
    // can connect during a `bind()` -> `chmod(0o600)` race window (zero `umask` mutation).
    let bind_path = path.clone();
    let std_listener =
        tokio::task::spawn_blocking(move || -> io::Result<std::os::unix::net::UnixListener> {
            let seq = BIND_STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
            let stage_dir = parent_dir.join(format!(".nd-b-{}-{seq}", std::process::id()));
            fs::DirBuilder::new().mode(0o700).create(&stage_dir)?;
            let staged_sock = stage_dir.join("s");
            let res = (|| -> io::Result<std::os::unix::net::UnixListener> {
                let listener = std::os::unix::net::UnixListener::bind(&staged_sock)?;
                fs::set_permissions(&staged_sock, fs::Permissions::from_mode(0o600))?;
                listener.set_nonblocking(true)?;
                fs::rename(&staged_sock, &bind_path)?;
                Ok(listener)
            })();
            let _ = fs::remove_dir_all(&stage_dir);
            res
        })
        .await
        .map_err(|e| IpcError::Io(io::Error::other(e.to_string())))??;

    Ok(UnixListener::from_std(std_listener)?)
}
