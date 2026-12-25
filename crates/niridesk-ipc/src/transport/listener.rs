//! Safe owner-only Unix-domain socket listener binding for `niridesk-shell` IPC.
//!
//! Creates missing parent directories with `0o700` permissions, validates existing paths via
//! `symlink_metadata`, refuses to clobber non-socket files or active daemons, removes genuinely
//! stale sockets only on `ConnectionRefused`, and sets `0o600` permissions after bind.
//! Does NOT own client RPC calls (`client.rs`) or the accept/dispatch loop (`server.rs`).
//! Safety invariants: never follows symlinks when inspecting an existing socket path and never
//! unlinks a socket on `EACCES` or any non-`ConnectionRefused` connect failure.

use std::fs;
use std::io;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::Path;

use tokio::net::{UnixListener, UnixStream};

use crate::framing::IpcError;

/// Bind a Unix domain socket at `path` with `0o600` owner-only permissions,
/// safely removing any stale leftover socket file only when `connect` gets `ConnectionRefused`.
pub async fn bind_unix_listener(path: impl AsRef<Path>) -> Result<UnixListener, IpcError> {
    let path = path.as_ref().to_path_buf();
    if let Some(parent) = path.parent().map(Path::to_path_buf)
        && !parent.as_os_str().is_empty()
    {
        tokio::task::spawn_blocking(move || {
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&parent)
        })
        .await
        .map_err(|e| IpcError::Io(io::Error::other(e.to_string())))??;
    }

    match tokio::fs::symlink_metadata(&path).await {
        Ok(meta) => {
            if meta.file_type().is_socket() {
                match UnixStream::connect(&path).await {
                    Ok(_) => {
                        return Err(IpcError::Io(io::Error::new(
                            io::ErrorKind::AddrInUse,
                            format!(
                                "active NiriDesk IPC daemon already listening on {}",
                                path.display()
                            ),
                        )));
                    }
                    Err(err) if err.kind() == io::ErrorKind::ConnectionRefused => {
                        if let Err(rm_err) = tokio::fs::remove_file(&path).await
                            && rm_err.kind() != io::ErrorKind::NotFound
                        {
                            return Err(IpcError::Io(rm_err));
                        }
                    }
                    Err(err) => {
                        return Err(IpcError::Io(err));
                    }
                }
            } else {
                return Err(IpcError::Io(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("refusing to overwrite non-socket file at {}", path.display()),
                )));
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(IpcError::Io(err)),
    }

    let listener = UnixListener::bind(&path)?;
    tokio::fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).await?;
    Ok(listener)
}
