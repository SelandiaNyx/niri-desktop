//! Passive manager status and approval-time workload checks. Bind the
//! current user's manager to the verified runtime directory. User engine
//! socket files are inspected by metadata only, never opened or followed.

use super::{Action, Change, Issue, Kind, Reason, Report, Result, systemd_ctrl};
use crate::{
    cmd_env::{SessionEnvScope, sanitized_system_command},
    polkit,
};
use niridesk_config::services::container::{self, Endpoint, Monitor};
use std::{
    env, fs,
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    time::{Duration, Instant},
};

type Read<T> = container::Result<T>;
const UNKNOWN: Reason = Reason::Unavailable;

fn user_dir() -> Read<PathBuf> {
    let uid = crate::fs_safe::effective_uid();
    let root = env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(format!("/run/user/{uid}")));
    if uid == 0
        || uid != crate::fs_safe::real_uid()
        || !root.is_absolute()
        || root.starts_with("/tmp")
        || root.starts_with("/var/tmp")
        || root
            .to_str()
            .is_none_or(|s| s.chars().any(char::is_control) || s.contains([';', ',', '%']))
    {
        return Err(UNKNOWN);
    }
    let directory = niridesk_fs::transaction::Directory::open(&root, uid).map_err(|_| UNKNOWN)?;
    directory.require_private().map_err(|_| UNKNOWN)?;
    Ok(root)
}

fn user_socket(kind: Kind) -> Read<Option<(u64, u64)>> {
    let names: &[&str] = match kind {
        Kind::Waydroid => return Ok(None),
        Kind::Docker => &["docker.sock"],
        Kind::Podman => &["podman/podman.sock"],
        Kind::Libvirt => &[
            "libvirt/libvirt-sock",
            "libvirt/virtqemud-sock",
            "libvirt/virtproxyd-sock",
        ],
    };
    let root = user_dir()?;
    let uid = crate::fs_safe::effective_uid();
    for name in names {
        if let Some(stamp) = endpoint(&root, name, uid)? {
            return Ok(Some(stamp));
        }
    }
    Ok(None)
}

fn endpoint(root: &Path, name: &str, uid: u32) -> Read<Option<(u64, u64)>> {
    use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};
    use rustix::io::Errno;
    // Relative lookup through a pinned parent never follows a replaced
    // subdirectory. An O_PATH descriptor cannot connect or wake a daemon.
    let path = root.join(name);
    let parent = path.parent().ok_or(UNKNOWN)?;
    let flags = OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let pinned = match openat2(
        CWD,
        parent,
        flags | OFlags::DIRECTORY,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    ) {
        Ok(fd) => fs::File::from(fd),
        Err(Errno::NOENT) if parent != root => return Ok(None),
        Err(_) => return Err(UNKNOWN),
    };
    let metadata = pinned.metadata().map_err(|_| UNKNOWN)?;
    if metadata.uid() != uid || metadata.mode() & 0o022 != 0 {
        return Err(UNKNOWN);
    }
    let leaf = path.file_name().ok_or(UNKNOWN)?;
    let fd = match openat2(
        &pinned,
        leaf,
        flags,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
    ) {
        Ok(fd) => fs::File::from(fd),
        Err(Errno::NOENT) => return Ok(None),
        Err(_) => return Err(UNKNOWN),
    };
    let item = fd.metadata().map_err(|_| UNKNOWN)?;
    if !item.file_type().is_socket() || item.uid() != uid || item.nlink() != 1 {
        return Err(UNKNOWN);
    }
    Ok(Some((item.dev(), item.ino())))
}

struct Local(Instant);
impl Local {
    fn new() -> Self {
        Self(Instant::now() + Duration::from_secs(5))
    }
}

impl Monitor for Local {
    fn query(&mut self, endpoint: Endpoint, args: &[&str]) -> Read<String> {
        if !endpoint.trusted() {
            return Err(UNKNOWN);
        }
        let mut program = if endpoint == Endpoint::User {
            let dir = user_dir()?;
            let mut cmd = sanitized_system_command("systemctl", SessionEnvScope::UserBus)
                .map_err(|_| UNKNOWN)?
                .into_std();
            if cmd.get_program() != endpoint.path() {
                return Err(UNKNOWN);
            }
            cmd.env("XDG_RUNTIME_DIR", &dir).env(
                "DBUS_SESSION_BUS_ADDRESS",
                format!("unix:path={}/bus", dir.display()),
            );
            cmd
        } else {
            let mut cmd = Command::new(endpoint.path());
            cmd.env_clear().env("PATH", "/usr/bin");
            cmd
        };
        if endpoint != Endpoint::Bus {
            let scope = if endpoint == Endpoint::User {
                "--user"
            } else {
                "--system"
            };
            program.args([scope, "--no-ask-password", "--no-pager", "--full"]);
        }
        program
            .current_dir("/")
            .env("LC_ALL", "C")
            .env("NO_COLOR", "1")
            .args(args);
        let limit = if endpoint == Endpoint::Bus {
            32 * 1024
        } else {
            512 * 1024
        };
        let remaining = self
            .0
            .checked_duration_since(Instant::now())
            .ok_or(UNKNOWN)?;
        let output = polkit::run_command_output_bounded_sync(
            program,
            remaining.min(Duration::from_secs(2)),
            limit + 1,
            "local manager observation",
        )
        .map_err(|_| UNKNOWN)?;
        if !output.status.success() || !output.stderr.is_empty() || output.stdout.len() > limit {
            return Err(UNKNOWN);
        }
        String::from_utf8(output.stdout).map_err(|_| UNKNOWN)
    }
    fn docker_idle(&mut self, pid: u32) -> Read<String> {
        container::docker_idle(pid)
    }
}

fn hint(kind: Kind, receipt: Option<(Kind, Action)>) -> Option<Action> {
    receipt
        .filter(|(source, _)| *source == kind)
        .map(|(_, op)| op)
}

pub(super) fn read_all() -> [Report; 4] {
    let mut sys = container::list(&mut Local::new(), false).into_iter();
    let mut user = container::list(&mut Local::new(), true).into_iter();
    let helper = polkit::config_helper_available();
    let receipt = systemd_ctrl::container_receipt();
    Kind::ALL.map(|kind| Report {
        kind,
        helper,
        receipt: hint(kind, receipt),
        system: sys
            .next()
            .unwrap_or(Err(UNKNOWN))
            .map(Arc::new)
            .map_err(Into::into),
        user: user
            .next()
            .unwrap_or(Err(UNKNOWN))
            .map(Arc::new)
            .map_err(Into::into),
        socket: user_socket(kind).map_err(Into::into),
    })
}

fn selected(kind: Kind) -> Report {
    let mut io = Local::new();
    Report {
        kind,
        system: container::read(&mut io, kind, false)
            .map(Arc::new)
            .map_err(Into::into),
        user: container::read(&mut io, kind, true)
            .map(Arc::new)
            .map_err(Into::into),
        socket: user_socket(kind).map_err(Into::into),
        helper: polkit::config_helper_available(),
        receipt: hint(kind, systemd_ctrl::container_receipt()),
    }
}

pub(super) async fn status(kind: Kind) -> Result<Report> {
    tokio::task::spawn_blocking(move || selected(kind))
        .await
        .map_err(|_| UNKNOWN.into())
}

pub(super) async fn verify(change: Change) -> Result<String> {
    tokio::task::spawn_blocking(move || {
        let current = selected(change.kind());
        if !change.matches(&current) {
            return Err(Issue::from(Reason::Changed));
        }
        Ok(container::review(
            &mut Local::new(),
            current.state()?,
            change.action,
        )?)
    })
    .await
    .map_err(|_| Issue::from(UNKNOWN))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs_safe::{effective_uid, sockets::SocketWorkspace};
    use std::io::ErrorKind;
    use std::os::unix::{fs::symlink, net::UnixListener};

    #[test]
    fn private_rootless_socket_is_identified_without_ever_connecting() {
        let dir = SocketWorkspace::new().unwrap();
        let uid = effective_uid();
        let name = "podman/podman.sock";
        assert_eq!(endpoint(&dir, name, uid), Ok(None));
        fs::create_dir(dir.join("podman")).unwrap();
        let path = dir.join(name);
        let listener = UnixListener::bind(&path).unwrap();
        listener.set_nonblocking(true).unwrap();
        let first = endpoint(&dir, name, uid).unwrap().unwrap();
        assert_eq!(listener.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
        fs::remove_file(&path).unwrap();
        let replacement = UnixListener::bind(&path).unwrap();
        assert_ne!(endpoint(&dir, name, uid), Ok(Some(first)));
        fs::remove_file(&path).unwrap();
        drop(replacement);
        fs::write(&path, b"unrelated").unwrap();
        assert!(endpoint(&dir, name, uid).is_err());
        fs::rename(dir.join("podman"), dir.join("original")).unwrap();
        symlink("original", dir.join("podman")).unwrap();
        assert!(endpoint(&dir, name, uid).is_err());
    }
}
