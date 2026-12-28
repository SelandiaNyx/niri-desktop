//! Shared endpoint discovery for Shell, Stage and wallpaper sockets.
//! Only select a private runtime directory or a private state leaf. No process
//! may fall back to a shared temporary root. No directory is created or chmodded
//! by discovery. Temporary diagnostic workspaces are allocated explicitly.

mod listener;
mod workspace;
pub use listener::{BindPolicy, BoundSocket, SocketPublication, bind_owner_socket};
pub use workspace::SocketWorkspace;

use std::env;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use crate::{lookup_user_passwd, real_uid};

pub const DEFAULT_SOCKET_NAME: &str = "niridesk-shell.sock";
pub const DEFAULT_STAGE_SOCKET_FILENAME: &str = "niridesk-stage.sock";
pub const DEFAULT_WALLPAPER_SOCKET_FILENAME: &str = "niridesk-wallpaperd.sock";

/// Reject relative paths, `..` traversal components, and shared temporary roots (`/tmp`, `/var/tmp`).
pub(crate) fn is_non_tmp_abs_clean(path: &Path) -> bool {
    path.is_absolute()
        && path.parent().is_some()
        && !path
            .as_os_str()
            .as_encoded_bytes()
            .iter()
            .any(u8::is_ascii_control)
        && !path.starts_with("/tmp")
        && !path.starts_with("/var/tmp")
        && !path.components().any(|c| matches!(c, Component::ParentDir))
}

/// Verify an existing directory entry is a real (non-symlink) directory owned by `uid` with no
/// forbidden permission bits (`0o077` for strict `0700` socket dirs, `0o022` for parent bases).
pub(crate) fn has_safe_dir_metadata(path: &Path, uid: u32, require_strict_0700: bool) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() || !meta.file_type().is_dir() || meta.uid() != uid {
        return false;
    }
    let forbidden_bits = if require_strict_0700 { 0o077 } else { 0o022 };
    meta.mode() & 0o700 == 0o700 && (meta.mode() & forbidden_bits) == 0
}

pub(crate) fn is_safe_base_dir(path: &Path, uid: u32, require_strict_0700: bool) -> bool {
    is_non_tmp_abs_clean(path) && has_safe_dir_metadata(path, uid, require_strict_0700)
}

/// Verify `base` is a clean non-`/tmp` directory owned by `uid` without group/other write bits,
/// and that every existing component in `suffix` is likewise a safe real directory owned by `uid`
/// with the final socket-holding leaf strictly private (`mode & 0o077 == 0`).
/// Missing suffix components are allowed because `bind_private_socket` creates them with `0o700`.
pub(crate) fn is_safe_nested_socket_dir(base: &Path, suffix: &[&str], uid: u32) -> bool {
    if !is_non_tmp_abs_clean(base) {
        return false;
    }
    if !has_safe_dir_metadata(base, uid, false) {
        return false;
    }
    let mut cur = base.to_path_buf();
    for (idx, comp) in suffix.iter().enumerate() {
        cur.push(comp);
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.file_type().is_dir() || meta.uid() != uid
                {
                    return false;
                }
                let is_leaf = idx + 1 == suffix.len();
                let forbidden_bits = if is_leaf { 0o077 } else { 0o022 };
                if (meta.mode() & forbidden_bits) != 0 || meta.mode() & 0o700 != 0o700 {
                    return false;
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => return true,
            Err(_) => return false,
        }
    }
    true
}

struct Locations {
    uid: u32,
    runtime: Option<PathBuf>,
    run_user: PathBuf,
    state: Option<PathBuf>,
    home: Option<PathBuf>,
}

impl Locations {
    fn from_env() -> Self {
        let uid = real_uid();
        Self {
            uid,
            runtime: env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from),
            run_user: PathBuf::from(format!("/run/user/{uid}")),
            state: env::var_os("XDG_STATE_HOME").map(PathBuf::from),
            home: env::var_os("HOME").map(PathBuf::from),
        }
    }

    fn resolve(
        &self,
        file: &str,
        leaf: &str,
        passwd_home: impl FnOnce() -> Option<PathBuf>,
    ) -> io::Result<PathBuf> {
        for dir in self.runtime.iter().chain(std::iter::once(&self.run_user)) {
            if is_safe_base_dir(dir, self.uid, true) {
                return Ok(dir.join(file));
            }
        }
        if let Some(state) = &self.state
            && is_safe_nested_socket_dir(state, &[leaf], self.uid)
        {
            return Ok(state.join(leaf).join(file));
        }
        // NSS resolution can involve remote services. Never call it on the common
        // XDG path, or if a usable HOME has already been supplied.
        let in_home = |dir: &Path| {
            is_safe_nested_socket_dir(dir, &[".local", "state", leaf], self.uid)
                .then(|| dir.join(".local/state").join(leaf).join(file))
        };
        self.home
            .as_deref()
            .and_then(in_home)
            .or_else(|| passwd_home().as_deref().and_then(in_home))
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no private socket directory"))
    }
}

fn resolve(file: &str, leaf: &str) -> io::Result<PathBuf> {
    let locations = Locations::from_env();
    locations.resolve(file, leaf, || {
        lookup_user_passwd(locations.uid)
            .ok()
            .map(|user| user.home_dir)
    })
}

/// PathBuf-returning clients keep the canonical per-user location as a last
/// resort. A missing runtime directory then yields an ordinary connection error.
fn canonical_user_path(file: &str) -> PathBuf {
    PathBuf::from(format!("/run/user/{}/{file}", real_uid()))
}

pub fn default_socket_path() -> PathBuf {
    resolve(DEFAULT_SOCKET_NAME, "niridesk-shell")
        .unwrap_or_else(|_| canonical_user_path(DEFAULT_SOCKET_NAME))
}

pub fn resolve_default_stage_socket_path() -> io::Result<PathBuf> {
    resolve(DEFAULT_STAGE_SOCKET_FILENAME, "niridesk-stage")
}

pub fn default_stage_socket_path() -> PathBuf {
    resolve_default_stage_socket_path()
        .unwrap_or_else(|_| canonical_user_path(DEFAULT_STAGE_SOCKET_FILENAME))
}

pub fn resolve_default_wallpaper_socket_path() -> io::Result<PathBuf> {
    resolve(DEFAULT_WALLPAPER_SOCKET_FILENAME, "niridesk-wallpaperd")
}

pub fn default_wallpaper_socket_path() -> PathBuf {
    resolve_default_wallpaper_socket_path()
        .unwrap_or_else(|_| canonical_user_path(DEFAULT_WALLPAPER_SOCKET_FILENAME))
}

#[cfg(test)]
mod tests;
