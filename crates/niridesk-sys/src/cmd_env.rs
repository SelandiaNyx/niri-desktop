//! Shared subprocess binary resolution and environment sanitization helpers for `niridesk-sys`.
//!
//! - **What this file owns**:
//!   - [`SAFE_SYSTEM_PATH`]: minimal system search path applied after `env_clear()`.
//!   - [`SessionEnvScope`]: explicit opt-in levels controlling which validated session variables
//!     a child process may inherit (`Minimal`, `UserBus`, `WaylandSession`, `NiriSession`).
//!   - [`resolve_abs_bin_in_path`]: strict bare-name lookup across absolute `PATH` segments and
//!     `SAFE_SYSTEM_PATH`, checking regular-file and Unix execute bits before clearing the env.
//!   - [`sanitized_std_command`] and [`sanitized_tokio_command`]: construct commands with an
//!     absolute resolved binary, `env_clear()`, `stdin(Stdio::null())`, `kill_on_drop(true)` (for
//!     Tokio), trusted `HOME`, fixed locale/color defaults, and scope-validated session variables.
//! - **Explicitly does NOT touch**: Privilege elevation (`polkit.rs`), timeout/output-cap execution
//!   runners (`polkit.rs`), or process lifecycle policies in domain modules.
//! - **Safety & fault-isolation invariants**: Rejects path separators, `..`, NUL, and control
//!   characters in executable names and forwarded env vars; never falls back to relative `PATH`
//!   segments or CWD; trusts `crate::fs_safe` for `HOME`; zero `unsafe` blocks and zero panics.

use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command as StdCommand, Stdio};

use tokio::process::Command as TokioCommand;

use crate::fs_safe;

/// Minimal safe `PATH` assigned to sanitized subprocesses after `env_clear()` and used as the
/// fallback lookup order when resolving bare executable names.
pub(crate) const SAFE_SYSTEM_PATH: &str =
    "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// Explicit allowlist tier controlling which validated session variables are forwarded after
/// `env_clear()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SessionEnvScope {
    /// Only `PATH`, `LC_ALL=C`, `NO_COLOR=1`, and validated trusted `HOME`.
    Minimal,
    /// `Minimal` plus validated `XDG_RUNTIME_DIR` and `DBUS_SESSION_BUS_ADDRESS`.
    UserBus,
    /// `UserBus` plus validated `WAYLAND_DISPLAY` and `XDG_SESSION_TYPE`.
    WaylandSession,
    /// `WaylandSession` plus validated `NIRI_SOCKET`.
    #[cfg(test)]
    NiriSession,
}

/// Reject empty names, `.`, `..`, path separators, NUL, and ASCII/Unicode control characters.
fn is_safe_bare_bin_name(bin: &str) -> bool {
    !bin.is_empty()
        && bin != "."
        && !bin.contains("..")
        && !bin.contains('/')
        && !bin.contains('\\')
        && !bin.contains('\0')
        && !bin.chars().any(char::is_control)
}

/// Require non-empty bytes free of ASCII control bytes (`< 0x20`, `0x7f`) and, when valid UTF-8,
/// free of Unicode control characters (including C1 controls `U+0080..=U+009F`).
fn has_no_control_bytes(val: &OsStr) -> bool {
    let bytes = val.as_bytes();
    !bytes.is_empty()
        && !bytes.iter().any(|&b| b < 0x20 || b == 0x7f)
        && val.to_str().is_none_or(|s| !s.chars().any(char::is_control))
}

fn is_valid_abs_env_path(val: &OsStr) -> bool {
    has_no_control_bytes(val) && Path::new(val).is_absolute()
}

fn is_valid_dbus_address(val: &OsStr) -> bool {
    has_no_control_bytes(val)
}

fn is_valid_wayland_display(val: &OsStr) -> bool {
    let bytes = val.as_bytes();
    has_no_control_bytes(val)
        && !bytes.contains(&b'/')
        && !bytes.contains(&b'\\')
        && bytes != b"."
        && !bytes.windows(2).any(|w| w == b"..")
}

fn is_valid_session_type(val: &OsStr) -> bool {
    matches!(
        val.as_bytes(),
        b"wayland" | b"x11" | b"tty" | b"mir" | b"unspecified"
    )
}

fn search_bin_in_dirs(bin: &str, mut dirs: impl Iterator<Item = PathBuf>) -> Option<PathBuf> {
    dirs.find_map(|dir| {
        if dir.as_os_str().is_empty() || !dir.is_absolute() {
            return None;
        }
        let candidate = dir.join(bin);
        // `fs::metadata` intentionally follows symlinks (e.g. Arch `/usr/bin/sh -> bash`)
        // while rejecting broken links, directories, and non-executable files.
        fs::metadata(&candidate)
            .is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
            .then_some(candidate)
    })
}

fn resolve_abs_bin_in_path_var(
    bin: &str,
    path_var: Option<&OsStr>,
    fallback_path: &str,
) -> Option<PathBuf> {
    if !is_safe_bare_bin_name(bin) {
        return None;
    }
    if let Some(pv) = path_var
        && let Some(found) = search_bin_in_dirs(bin, env::split_paths(pv))
    {
        return Some(found);
    }
    search_bin_in_dirs(bin, env::split_paths(fallback_path))
}

/// Resolve a bare executable name strictly within absolute `PATH` segments, falling back to
/// [`SAFE_SYSTEM_PATH`]. Relative/empty segments, path separators, `..`, NUL, and control
/// characters are always rejected so lookups never consult CWD.
pub(crate) fn resolve_abs_bin_in_path(bin: &str) -> Option<PathBuf> {
    resolve_abs_bin_in_path_var(bin, env::var_os("PATH").as_deref(), SAFE_SYSTEM_PATH)
}

/// A dry run that gates a privileged command must use the same system executable as Polkit.
/// PATH from the graphical session may include user tools with the same basename.
pub(crate) fn resolve_polkit_target(bin: &str) -> Option<PathBuf> {
    resolve_abs_bin_in_path_var(bin, None, crate::polkit::SANITIZED_PKEXEC_PATH)
}

/// Resolve a trusted, absolute, control-character-free `HOME` via `crate::fs_safe`.
/// If `$HOME` fails the control-character check, fall back directly to `getpwuid_r`'s `pw_dir`.
fn resolve_trusted_home_dir() -> Option<OsString> {
    if let Ok(home) = fs_safe::resolve_home_dir_trusted()
        && is_valid_abs_env_path(home.as_os_str())
    {
        return Some(home.into_os_string());
    }
    fs_safe::lookup_effective_user_passwd()
        .ok()
        .map(|info| info.home_dir)
        .filter(|p| is_valid_abs_env_path(p.as_os_str()))
        .map(PathBuf::into_os_string)
}

fn collect_sanitized_env(
    scope: SessionEnvScope,
    trusted_home: Option<&OsStr>,
    lookup: impl Fn(&str) -> Option<OsString>,
) -> Vec<(&'static str, OsString)> {
    let mut vars = vec![
        ("PATH", OsString::from(SAFE_SYSTEM_PATH)),
        ("LC_ALL", OsString::from("C")),
        ("NO_COLOR", OsString::from("1")),
    ];

    if let Some(home) = trusted_home.filter(|&h| is_valid_abs_env_path(h)) {
        vars.push(("HOME", home.to_os_string()));
    }

    let needs_user_bus = match scope {
        SessionEnvScope::UserBus | SessionEnvScope::WaylandSession => true,
        #[cfg(test)]
        SessionEnvScope::NiriSession => true,
        SessionEnvScope::Minimal => false,
    };
    if needs_user_bus {
        if let Some(val) = lookup("XDG_RUNTIME_DIR").filter(|v| is_valid_abs_env_path(v)) {
            vars.push(("XDG_RUNTIME_DIR", val));
        }
        if let Some(val) = lookup("DBUS_SESSION_BUS_ADDRESS").filter(|v| is_valid_dbus_address(v)) {
            vars.push(("DBUS_SESSION_BUS_ADDRESS", val));
        }
    }

    let needs_wayland = match scope {
        SessionEnvScope::WaylandSession => true,
        #[cfg(test)]
        SessionEnvScope::NiriSession => true,
        SessionEnvScope::Minimal | SessionEnvScope::UserBus => false,
    };
    if needs_wayland {
        if let Some(val) = lookup("WAYLAND_DISPLAY").filter(|v| is_valid_wayland_display(v)) {
            vars.push(("WAYLAND_DISPLAY", val));
        }
        if let Some(val) = lookup("XDG_SESSION_TYPE").filter(|v| is_valid_session_type(v)) {
            vars.push(("XDG_SESSION_TYPE", val));
        }
    }

    #[cfg(test)]
    if matches!(scope, SessionEnvScope::NiriSession)
        && let Some(val) = lookup("NIRI_SOCKET").filter(|v| is_valid_abs_env_path(v))
    {
        vars.push(("NIRI_SOCKET", val));
    }

    vars
}

fn apply_sanitized_env_std(
    cmd: &mut StdCommand,
    scope: SessionEnvScope,
    trusted_home: Option<&OsStr>,
    lookup: impl Fn(&str) -> Option<OsString>,
) {
    cmd.env_clear();
    for (key, val) in collect_sanitized_env(scope, trusted_home, lookup) {
        cmd.env(key, val);
    }
}

fn apply_sanitized_env_tokio(
    cmd: &mut TokioCommand,
    scope: SessionEnvScope,
    trusted_home: Option<&OsStr>,
    lookup: impl Fn(&str) -> Option<OsString>,
) {
    cmd.env_clear();
    for (key, val) in collect_sanitized_env(scope, trusted_home, lookup) {
        cmd.env(key, val);
    }
}

fn resolve_command_bin(bin: &str) -> io::Result<PathBuf> {
    resolve_abs_bin_in_path(bin).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("executable not found or rejected in PATH: {bin:?}"),
        )
    })
}

/// Construct a sanitized `std::process::Command` with an absolute resolved binary, cleared
/// environment, `stdin(Stdio::null())`, and only validated variables allowed by `scope`.
///
/// The binary is resolved *before* `env_clear()` so `execvp` never re-reads the parent's `PATH`.
pub(crate) fn sanitized_std_command(bin: &str, scope: SessionEnvScope) -> io::Result<StdCommand> {
    let abs_bin = resolve_command_bin(bin)?;
    let trusted_home = resolve_trusted_home_dir();
    let mut cmd = StdCommand::new(abs_bin);
    cmd.stdin(Stdio::null());
    apply_sanitized_env_std(&mut cmd, scope, trusted_home.as_deref(), |k| env::var_os(k));
    Ok(cmd)
}

/// Construct a sanitized `tokio::process::Command` with an absolute resolved binary, cleared
/// environment, `stdin(Stdio::null())`, `kill_on_drop(true)`, and only validated variables
/// allowed by `scope`.
///
/// The binary is resolved *before* `env_clear()` so `execvp` never re-reads the parent's `PATH`.
pub(crate) fn sanitized_tokio_command(
    bin: &str,
    scope: SessionEnvScope,
) -> io::Result<TokioCommand> {
    Ok(sanitized_tokio_program(resolve_command_bin(bin)?, scope))
}

/// Resolve read-only authorization checks exactly as the Polkit target. A session-local
/// executable with the same name must never supply unit identities or package ownership.
pub(crate) fn sanitized_system_command(
    bin: &str,
    scope: SessionEnvScope,
) -> io::Result<TokioCommand> {
    let path = resolve_polkit_target(bin).ok_or(io::ErrorKind::NotFound)?;
    Ok(sanitized_tokio_program(path, scope))
}

/// Execute this exact image again, even during a rolling package upgrade.
/// The kernel's self link stays bound to the running binary. Resolving it
/// to a pathname first could instead launch a different helper protocol.
pub(crate) fn sanitized_tokio_reexec() -> TokioCommand {
    sanitized_tokio_program(PathBuf::from("/proc/self/exe"), SessionEnvScope::Minimal)
}

fn sanitized_tokio_program(abs_bin: PathBuf, scope: SessionEnvScope) -> TokioCommand {
    let trusted_home = resolve_trusted_home_dir();
    let mut cmd = TokioCommand::new(abs_bin);
    cmd.stdin(Stdio::null()).kill_on_drop(true);
    apply_sanitized_env_tokio(&mut cmd, scope, trusted_home.as_deref(), |k| {
        env::var_os(k)
    });
    cmd
}

#[cfg(test)]
#[path = "cmd_env_tests.rs"]
mod tests;
