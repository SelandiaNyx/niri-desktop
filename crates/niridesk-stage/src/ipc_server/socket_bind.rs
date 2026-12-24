//! Safe `0600` Unix-domain listener binding and inode-verified stale cleanup for `niridesk-stage`.
//!
//! - **What this file owns**: `bind_private_listener` and `unlink_if_same_inode`.
//! - **Safety invariants**:
//!   - Refuses symlinks, non-sockets, and sockets owned by a different effective UID before probing
//!     or unlinking.
//!   - Captures `(dev, ino)` from the staging socket *before* atomic `rename()` so a concurrent
//!     replacement can never poison `bound_inode`.

use std::fs::{self, DirBuilder};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// Bounded timeout when probing whether an existing socket path belongs to a live daemon.
const STALE_PROBE_TIMEOUT: Duration = Duration::from_millis(250);

static BIND_STAGE_SEQ: AtomicU64 = AtomicU64::new(1);

fn current_euid() -> u32 {
    // SAFETY: `libc::geteuid()` is infallible and thread-safe.
    unsafe { libc::geteuid() }
}

pub(super) fn bind_private_listener(
    socket_path: &Path,
) -> Result<(UnixListener, Option<(u64, u64)>), String> {
    if socket_path.as_os_str().is_empty() {
        return Err("IPC socket path cannot be empty".to_string());
    }
    let parent = socket_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if !parent.exists() {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)
            .map_err(|err| {
                format!(
                    "failed to create IPC socket directory '{}': {err}",
                    parent.display()
                )
            })?;
    }

    inspect_and_clear_stale_socket(socket_path)?;

    let seq = BIND_STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
    let stage_path = parent.join(format!(".niridesk-stage-{}-{seq}.sock", std::process::id()));
    let _ = fs::remove_file(&stage_path);

    let listener = match UnixListener::bind(&stage_path) {
        Ok(l) => l,
        Err(err) => {
            let _ = fs::remove_file(&stage_path);
            return Err(format!(
                "failed to bind staging IPC socket '{}': {err}",
                stage_path.display()
            ));
        }
    };

    if let Err(err) = fs::set_permissions(&stage_path, fs::Permissions::from_mode(0o600)) {
        drop(listener);
        let _ = fs::remove_file(&stage_path);
        return Err(format!(
            "failed to restrict staging IPC socket '{}' to 0600: {err}",
            stage_path.display()
        ));
    }

    // Capture inode from the private staging socket *before* renaming into the public path so a
    // concurrent replacement cannot poison `bound_inode`.
    let bound_inode = fs::symlink_metadata(&stage_path)
        .ok()
        .map(|m| (m.dev(), m.ino()));

    if let Err(err) = fs::rename(&stage_path, socket_path) {
        drop(listener);
        let _ = fs::remove_file(&stage_path);
        return Err(format!(
            "failed to atomically move IPC socket '{}' -> '{}': {err}",
            stage_path.display(),
            socket_path.display()
        ));
    }

    if let Err(err) = listener.set_nonblocking(true) {
        drop(listener);
        unlink_if_same_inode(socket_path, bound_inode);
        return Err(format!("failed to set IPC listener non-blocking: {err}"));
    }

    Ok((listener, bound_inode))
}

pub(super) fn unlink_if_same_inode(socket_path: &Path, bound_inode: Option<(u64, u64)>) {
    if let Some((expected_dev, expected_ino)) = bound_inode
        && let Ok(meta) = fs::symlink_metadata(socket_path)
        && meta.file_type().is_socket()
        && meta.dev() == expected_dev
        && meta.ino() == expected_ino
    {
        let _ = fs::remove_file(socket_path);
    }
}

fn inspect_and_clear_stale_socket(socket_path: &Path) -> Result<(), String> {
    let meta = match fs::symlink_metadata(socket_path) {
        Ok(m) => m,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            return Err(format!(
                "failed to stat existing IPC socket path '{}': {err}",
                socket_path.display()
            ));
        }
    };

    if meta.file_type().is_symlink() {
        return Err(format!(
            "refusing to bind or unlink symlink at socket path '{}'",
            socket_path.display()
        ));
    }
    if !meta.file_type().is_socket() {
        return Err(format!(
            "refusing to replace non-socket file at '{}'",
            socket_path.display()
        ));
    }
    if meta.uid() != current_euid() {
        return Err(format!(
            "refusing to probe or unlink IPC socket '{}' owned by uid {}",
            socket_path.display(),
            meta.uid()
        ));
    }

    // Probe whether a live daemon owns the socket before removing it.
    match UnixStream::connect(socket_path) {
        Ok(mut stream) => {
            let _ = stream.set_read_timeout(Some(STALE_PROBE_TIMEOUT));
            let _ = stream.set_write_timeout(Some(STALE_PROBE_TIMEOUT));
            let _ = stream.write_all(b"{\"type\":\"ping\"}\n");
            let mut resp = [0u8; 256];
            let _ = stream.read(&mut resp);
            Err(format!(
                "another niridesk-stage instance is already listening at '{}'",
                socket_path.display()
            ))
        }
        Err(err)
            if matches!(
                err.kind(),
                io::ErrorKind::ConnectionRefused | io::ErrorKind::NotFound
            ) =>
        {
            fs::remove_file(socket_path).map_err(|rm_err| {
                format!(
                    "failed to unlink stale IPC socket '{}': {rm_err}",
                    socket_path.display()
                )
            })
        }
        Err(err) => Err(format!(
            "cannot verify existing IPC socket '{}': {err}",
            socket_path.display()
        )),
    }
}
