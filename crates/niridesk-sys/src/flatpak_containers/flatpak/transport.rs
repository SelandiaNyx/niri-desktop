//! Audited Flatpak CLI boundary. The same trusted executable and validated
//! XDG roots back list, info and the detached launch. Only system mutations
//! enter Polkit. A detached app has no captured pipes and a shared reaper.

use std::env;
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};

use super::super::common::{
    DetachedLaunchSpec, FLATPAK_MUTATE_TIMEOUT, PROBE_TIMEOUT, is_polkit_auth_denial,
};
use super::{FlatpakError as Error, parse::MAX_FLATPAK_LIST_BYTES, store::Store};
use crate::cmd_env::{SessionEnvScope, resolve_polkit_target, sanitized_system_command};
use crate::desktop_launch;
use crate::fs_safe::resolve_xdg_dir_strict;
use crate::polkit::{self, PkexecError, run_command_output_bounded_async, run_pkexec_strict_async};

pub(super) trait Transport {
    async fn query(&self, args: Vec<String>) -> Result<String, Error>;
    async fn mutate(&self, args: Vec<String>, system: bool) -> Result<(), Error>;
    fn launch(&self, spec: DetachedLaunchSpec) -> Result<(), Error>;
    fn scoped(&self) -> bool;
}

impl From<PkexecError> for Error {
    fn from(e: PkexecError) -> Self {
        match e {
            PkexecError::Dismissed => Self::Cancelled,
            PkexecError::AuthOrExecFailed(_) => Self::Denied,
            PkexecError::NotFound => Self::Missing,
            PkexecError::TimedOut { .. } => Self::Timeout,
            PkexecError::CommandFailed { .. } => Self::Failed,
            PkexecError::Io(_) => Self::Unavailable,
        }
    }
}

fn checked(path: &Path) -> bool {
    path.is_absolute()
        && path.parent().is_some()
        && !path.components().any(|p| p == Component::ParentDir)
        && !path
            .as_os_str()
            .as_encoded_bytes()
            .iter()
            .any(u8::is_ascii_control)
}

pub(super) struct Cli {
    pub store: Store,
    roots: Vec<(&'static str, PathBuf)>,
}

impl Cli {
    pub fn new() -> Result<Self, Error> {
        if resolve_polkit_target("flatpak").is_none() {
            return Err(Error::Missing);
        }
        // The elevated CLI intentionally never inherits session overrides.
        // Refuse an alternate system inventory instead of authorizing a
        // different system installation under the same ID.
        if ["FLATPAK_SYSTEM_DIR", "FLATPAK_CONFIG_DIR"]
            .into_iter()
            .any(|k| env::var_os(k).is_some_and(|v| !v.is_empty()))
        {
            return Err(Error::Unsupported);
        }
        let mut roots = Vec::new();
        let mut resolve = |name, default| {
            let path = resolve_xdg_dir_strict(name, default).map_err(|_| Error::Unavailable)?;
            if !checked(&path) {
                return Err(Error::Unsupported);
            }
            roots.push((name, path.clone()));
            Ok(path)
        };
        let data = resolve("XDG_DATA_HOME", ".local/share")?;
        let state = resolve("XDG_STATE_HOME", ".local/state")?;
        resolve("XDG_CONFIG_HOME", ".config")?;
        resolve("XDG_CACHE_HOME", ".cache")?;
        let user = env::var_os("FLATPAK_USER_DIR")
            .filter(|v| !v.is_empty())
            .map_or_else(|| data.join("flatpak"), PathBuf::from);
        if !checked(&user) {
            return Err(Error::Unsupported);
        }
        roots.push(("FLATPAK_USER_DIR", user.clone()));
        Ok(Self {
            store: Store {
                user,
                history: state.join("niridesk/flatpak"),
            },
            roots,
        })
    }

    fn command(&self, bin: &str, gui: bool) -> Result<tokio::process::Command, Error> {
        let scope = if gui {
            SessionEnvScope::WaylandSession
        } else {
            SessionEnvScope::UserBus
        };
        let mut cmd = sanitized_system_command(bin, scope).map_err(|_| Error::Missing)?;
        for (name, path) in &self.roots {
            cmd.env(name, path);
        }
        if gui {
            for name in ["XDG_CONFIG_DIRS", "XDG_DATA_DIRS"] {
                if let Some(value) = env::var_os(name)
                    && env::split_paths(&value).all(|p| checked(&p))
                {
                    cmd.env(name, value);
                }
            }
            if let Some(value) = env::var_os("XAUTHORITY")
                && checked(Path::new(&value))
            {
                cmd.env("XAUTHORITY", value);
            }
            // Preserve local Xwayland and the user's locale for the launched
            // application. Never pass these through to an elevated process.
            if let Ok(display) = env::var("DISPLAY")
                && display.strip_prefix(':').is_some_and(|v| {
                    !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit() || b == b'.')
                })
            {
                cmd.env("DISPLAY", display);
            }
            for name in ["LANG", "LC_MESSAGES", "LC_ALL"] {
                if let Ok(value) = env::var(name)
                    && !value.is_empty()
                    && value.len() <= 128
                    && value
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"_-.@".contains(&c))
                {
                    cmd.env(name, value);
                    if name != "LC_ALL" {
                        cmd.env_remove("LC_ALL");
                    }
                }
            }
        }
        Ok(cmd)
    }

    // The portal inspector only needs local installation metadata. Supplying an
    // explicit unreachable socket also prevents libdbus from autolaunching a
    // session bus or a system helper if their addresses are absent.
    pub(super) async fn local_query(&self, args: Vec<String>) -> Result<String, Error> {
        let mut cmd = sanitized_system_command("flatpak", SessionEnvScope::Minimal)
            .map_err(|_| Error::Missing)?;
        for (name, path) in &self.roots {
            cmd.env(name, path);
        }
        cmd.env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/dev/null")
            .env("DBUS_SYSTEM_BUS_ADDRESS", "unix:path=/dev/null");
        Self::probe(cmd, args).await
    }

    async fn probe(mut cmd: tokio::process::Command, args: Vec<String>) -> Result<String, Error> {
        cmd.args(args);
        let out = run_command_output_bounded_async(
            cmd,
            PROBE_TIMEOUT,
            MAX_FLATPAK_LIST_BYTES + 1,
            "Flatpak probe",
        )
        .await?;
        if !out.status.success() {
            return Err(Error::Unavailable);
        }
        // flatpak list can warn and skip a damaged deployment while exiting
        // zero. Do not use such a catalog as proof of absence after removal.
        if out.stdout.len() > MAX_FLATPAK_LIST_BYTES || !out.stderr.is_empty() {
            return Err(Error::Unsupported);
        }
        String::from_utf8(out.stdout).map_err(|_| Error::Unsupported)
    }
}

impl Transport for Cli {
    async fn query(&self, args: Vec<String>) -> Result<String, Error> {
        Self::probe(self.command("flatpak", false)?, args).await
    }

    async fn mutate(&self, mut args: Vec<String>, system: bool) -> Result<(), Error> {
        if system {
            let executable = resolve_polkit_target("flatpak").ok_or(Error::Missing)?;
            args.insert(0, executable.to_str().ok_or(Error::Missing)?.into());
            run_pkexec_strict_async(&args, FLATPAK_MUTATE_TIMEOUT, "Flatpak").await?;
        } else {
            let mut cmd = self.command("flatpak", false)?;
            cmd.args(args);
            let out = run_command_output_bounded_async(
                cmd,
                FLATPAK_MUTATE_TIMEOUT,
                128 * 1024,
                "Flatpak",
            )
            .await?;
            if !out.status.success() {
                let code = out.status.code().unwrap_or(-1);
                if is_polkit_auth_denial(code, &String::from_utf8_lossy(&out.stderr)) {
                    return Err(Error::Denied);
                }
                return Err(Error::Failed);
            }
        }
        Ok(())
    }

    fn scoped(&self) -> bool {
        desktop_launch::user_systemd_is_active()
    }

    fn launch(&self, spec: DetachedLaunchSpec) -> Result<(), Error> {
        let mut cmd = self.command(&spec.program, true)?;
        if spec.use_systemd_scope {
            let (flags, _, args) =
                desktop_launch::split_scope(&spec.args).ok_or(Error::Unsupported)?;
            cmd.args(flags)
                .arg(resolve_polkit_target("flatpak").ok_or(Error::Missing)?)
                .args(args);
        } else {
            cmd.args(&spec.args);
        }
        desktop_launch::spawn(cmd.into_std(), None).map_err(|_| Error::Failed)?;
        Ok(())
    }
}

pub(super) fn system_path() -> &'static OsStr {
    OsStr::new(polkit::SANITIZED_PKEXEC_PATH)
}
