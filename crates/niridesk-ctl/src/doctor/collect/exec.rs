//! Bounded async subprocess runner and `PATH` executable lookup for `niridesk-ctl doctor`.
//!
//! - **Owns**: Hardened executable lookup ([`find_in_path`]), non-blocking pipe drain with byte cap
//!   (`drain_async_bounded`), and timeout-bounded subprocess runner ([`run_bounded_cmd`]).
//! - **Does NOT own**: Specific diagnostic probes (`system_probes.rs`, `ipc_probe.rs`), sysfs
//!   topology discovery (`crate::doctor::topology`), PII redaction (`crate::doctor::redact`), or
//!   concurrent report orchestration (`mod.rs`).
//! - **Safety & hardware boundaries**: Strictly resolves executables to absolute paths (bare names
//!   against fixed `SANITIZED_PATH` only; relative paths rejected) BEFORE `env_clear()`, restores
//!   only `PATH`, `LC_ALL=C`, `NO_COLOR=1`, and per-probe validated env vars (`HOME`,
//!   `XDG_CONFIG_HOME`, `XDG_RUNTIME_DIR`, `unix:` `DBUS_SESSION_BUS_ADDRESS`; `NIRI_SOCKET` is
//!   never forwarded); caps every subprocess at `3 s` with `Stdio::null()`, `kill_on_drop(true)`,
//!   and `256 KiB` per-stream retention while draining excess bytes to EOF; zero GTK, zero
//!   `niridesk-sys`.

use std::env;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::process::Command;

const PROBE_TIMEOUT: Duration = Duration::from_secs(3);
pub(in crate::doctor) const MAX_DOCTOR_CMD_STREAM_BYTES: usize = 256 * 1024;
/// Fixed safe `PATH` restored after `env_clear()` so ambient `PATH` entries cannot hijack lookups.
const SANITIZED_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/bin:/usr/sbin:/bin";
/// Per-probe minimal environment allowlist applied after `env_clear()`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ProbeEnv {
    /// Only `PATH`, `LC_ALL=C`, and `NO_COLOR=1`.
    #[cfg(test)]
    Minimal,
    /// Read priorities only. Any extra output makes this probe unavailable.
    Priorities,
    /// The status code is enough for a bundle. Drop validation excerpts at source.
    ConfigStatus,
    /// Strict unit properties with no stderr coalescing.
    UnitSummary,
    /// Config validators (`niri validate -c`): adds validated `HOME` and `XDG_CONFIG_HOME`.
    Config,
    /// User-session systemd probes (`systemctl --user`, `journalctl --user`): adds validated
    /// `XDG_RUNTIME_DIR` and `unix:` `DBUS_SESSION_BUS_ADDRESS`.
    UserBus,
}

/// Validate an env value for child passthrough: non-empty and free of `\0` / ASCII control bytes.
///
/// Inspects raw Unix bytes so valid non-ASCII UTF-8 paths remain usable while blocking control
/// bytes (`0x00..=0x1f`, `0x7f`).
fn safe_env_value(val: &OsStr) -> Option<&OsStr> {
    let bytes = val.as_bytes();
    if bytes.is_empty() || bytes.iter().any(u8::is_ascii_control) {
        return None;
    }
    Some(val)
}

/// Validate a path env var: passes [`safe_env_value`], is strictly absolute, and has no `..`.
fn safe_env_path(val: &OsStr) -> Option<&OsStr> {
    let clean = safe_env_value(val)?;
    let path = Path::new(clean);
    (path.is_absolute() && !path.components().any(|c| matches!(c, Component::ParentDir)))
        .then_some(clean)
}

/// Validate `DBUS_SESSION_BUS_ADDRESS`: control-free and restricted to local `unix:` transports
/// so `tcp:` or `autolaunch:` addresses cannot trigger remote dials or spawn helpers.
fn safe_dbus_address(val: &OsStr) -> Option<&OsStr> {
    let clean = safe_env_value(val)?;
    clean.as_bytes().starts_with(b"unix:").then_some(clean)
}

/// Clear the child environment and restore only the minimal allowlist needed by `profile`.
fn apply_sanitized_env(cmd: &mut Command, profile: ProbeEnv) {
    cmd.env_clear()
        .env("PATH", SANITIZED_PATH)
        .env("LC_ALL", "C")
        .env("NO_COLOR", "1");
    match profile {
        #[cfg(test)]
        ProbeEnv::Minimal => {}
        ProbeEnv::Priorities => {}
        ProbeEnv::Config | ProbeEnv::ConfigStatus => {
            for key in ["HOME", "XDG_CONFIG_HOME"] {
                if let Some(val) = env::var_os(key)
                    && let Some(clean) = safe_env_path(&val)
                {
                    cmd.env(key, clean);
                }
            }
        }
        ProbeEnv::UserBus | ProbeEnv::UnitSummary => {
            if let Some(val) = env::var_os("XDG_RUNTIME_DIR")
                && let Some(clean) = safe_env_path(&val)
            {
                cmd.env("XDG_RUNTIME_DIR", clean);
            }
            if let Some(val) = env::var_os("DBUS_SESSION_BUS_ADDRESS")
                && let Some(clean) = safe_dbus_address(&val)
            {
                cmd.env("DBUS_SESSION_BUS_ADDRESS", clean);
            }
        }
    }
}

fn is_executable_file(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
}

fn is_valid_bin_name(bin: &str) -> bool {
    !bin.is_empty() && bin != "." && bin != ".." && !bin.contains('/') && !bin.contains('\0')
}

/// Resolve bare `bin` to an executable regular file in an absolute segment of `path_var`.
fn find_executable_in(bin: &str, path_var: &OsStr) -> Option<PathBuf> {
    if !is_valid_bin_name(bin) {
        return None;
    }
    env::split_paths(path_var).find_map(|dir| {
        // Per POSIX, empty segments mean cwd; reject them alongside relative directories.
        if dir.as_os_str().is_empty() || !dir.is_absolute() {
            return None;
        }
        let p = dir.join(bin);
        is_executable_file(&p).then_some(p)
    })
}

fn find_in_path_in(bin: &str, path_var: &OsStr) -> bool {
    find_executable_in(bin, path_var).is_some()
}

/// Resolve `program` strictly to an executable absolute path (rejects relative paths and never
/// consults ambient `PATH`).
fn resolve_executable_in(program: &str, sanitized_path: &OsStr) -> Option<PathBuf> {
    if program.is_empty() || program.contains('\0') {
        return None;
    }
    let path = Path::new(program);
    if path.is_absolute() {
        return is_executable_file(path).then(|| path.to_path_buf());
    }
    if program.contains('/') {
        return None;
    }
    find_executable_in(program, sanitized_path)
}

pub(super) fn find_in_path(bin: &str) -> bool {
    let Some(path_var) = env::var_os("PATH") else {
        return false;
    };
    find_in_path_in(bin, &path_var)
}

pub(super) fn has_sanitized_bin(bin: &str) -> bool {
    resolve_executable_in(bin, OsStr::new(SANITIZED_PATH)).is_some()
}

/// Read up to `cap` bytes from an async pipe while draining any remaining bytes into a tiny
/// scratch buffer until EOF so producers never fail with premature `SIGPIPE` and memory stays bounded.
async fn drain_async_bounded<R: tokio::io::AsyncRead + Unpin>(
    mut reader: R,
    cap: usize,
) -> std::io::Result<Vec<u8>> {
    let mut kept = Vec::new();
    let mut scratch = [0_u8; 4096];
    loop {
        let n = reader.read(&mut scratch).await?;
        if n == 0 {
            break;
        }
        let rem = cap.saturating_sub(kept.len());
        if rem > 0 {
            let take = n.min(rem);
            kept.extend_from_slice(&scratch[..take]);
        }
    }
    Ok(kept)
}

#[cfg(test)]
pub(in crate::doctor) async fn run_bounded_cmd(
    program: &str,
    args: &[&str],
) -> Result<(bool, String), String> {
    run_bounded_cmd_with_env(program, args, ProbeEnv::Minimal).await
}

pub(in crate::doctor) async fn run_bounded_cmd_with_env(
    program: &str,
    args: &[&str],
    env_profile: ProbeEnv,
) -> Result<(bool, String), String> {
    if env_profile == ProbeEnv::UnitSummary
        && env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some_and(|value| {
            !value.as_bytes().starts_with(b"unix:path=/")
                || value.as_bytes().contains(&b';')
                || safe_dbus_address(&value).is_none()
        })
    {
        return Err("unsupported session transport".into());
    }
    let resolved = resolve_executable_in(program, OsStr::new(SANITIZED_PATH))
        .ok_or_else(|| format!("refusing to execute unresolved or invalid program '{program}'"))?;
    let mut cmd = Command::new(&resolved);
    cmd.args(args);
    apply_sanitized_env(&mut cmd, env_profile);
    let stream = || {
        if env_profile == ProbeEnv::ConfigStatus {
            Stdio::null()
        } else {
            Stdio::piped()
        }
    };
    cmd.stdin(Stdio::null())
        .stdout(stream())
        .stderr(stream())
        .kill_on_drop(true);
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to execute {program}: {e}"))?;
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let waited = tokio::time::timeout(PROBE_TIMEOUT, async {
        let read_out = async {
            match stdout_pipe {
                Some(pipe) => drain_async_bounded(pipe, MAX_DOCTOR_CMD_STREAM_BYTES).await,
                None => Ok(Vec::new()),
            }
        };
        let read_err = async {
            match stderr_pipe {
                Some(pipe) => drain_async_bounded(pipe, MAX_DOCTOR_CMD_STREAM_BYTES).await,
                None => Ok(Vec::new()),
            }
        };
        let (status_res, raw_out, raw_err) = tokio::join!(child.wait(), read_out, read_err);
        Ok::<_, std::io::Error>((status_res?, raw_out?, raw_err?))
    })
    .await;
    let (status, raw_out, raw_err) = match waited {
        Ok(Ok(tuple)) => tuple,
        Ok(Err(e)) => {
            let _ = child.start_kill();
            let _ = tokio::time::timeout(Duration::from_millis(200), child.wait()).await;
            return Err(format!("failed to execute {program}: {e}"));
        }
        Err(_) => {
            let _ = child.start_kill();
            let _ = tokio::time::timeout(Duration::from_millis(200), child.wait()).await;
            return Err(format!(
                "{program} timed out after {}s",
                PROBE_TIMEOUT.as_secs()
            ));
        }
    };
    if matches!(env_profile, ProbeEnv::Priorities | ProbeEnv::UnitSummary) {
        // A missing optional service can fail a systemctl batch. Keep only
        // complete, known stdout blocks from unaffected units. Journal
        // counts, on the other hand, need a complete and successful sample.
        if raw_out.len() >= MAX_DOCTOR_CMD_STREAM_BYTES
            || (env_profile == ProbeEnv::Priorities && (!status.success() || !raw_err.is_empty()))
        {
            return Err("probe was incomplete".into());
        }
        let text = String::from_utf8(raw_out).map_err(|_| "invalid probe output")?;
        return Ok((status.success(), text));
    }
    let stdout = String::from_utf8_lossy(&raw_out);
    let stderr = String::from_utf8_lossy(&raw_err);
    let combined = match (stdout.trim().is_empty(), stderr.trim().is_empty()) {
        (false, false) => format!("{}\n{}", stdout.trim(), stderr.trim()),
        (false, true) => stdout.trim().to_string(),
        (true, false) => stderr.trim().to_string(),
        (true, true) => String::new(),
    };
    Ok((status.success(), combined))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let path = env::temp_dir().join(format!(
                "niridesk-ctl-exec-{tag}-{}-{nanos}",
                std::process::id()
            ));
            fs::create_dir(&path).expect("create temp test dir");
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn safe_env_path_allows_only_clean_absolute_paths() {
        assert_eq!(
            safe_env_path(OsStr::new("/home/alice")),
            Some(OsStr::new("/home/alice"))
        );
        assert_eq!(
            safe_env_path(OsStr::new("/run/user/1000")),
            Some(OsStr::new("/run/user/1000"))
        );
        assert_eq!(
            safe_env_path(OsStr::new("/home/用户")),
            Some(OsStr::new("/home/用户"))
        );
        for bad in [
            b"".as_slice(),
            b"relative/path",
            b"./config",
            b"/run/user/../1000",
            b"/tmp/a\0b",
            b"/tmp/a\nb",
            b"/tmp/a\rb",
            b"/tmp/a\tb",
            b"/tmp/a\x1bb",
            b"/tmp/a\x7fb",
        ] {
            assert_eq!(safe_env_path(OsStr::from_bytes(bad)), None, "bad={bad:?}");
        }
    }

    #[test]
    fn safe_env_value_and_dbus_address_validate_inputs() {
        let dbus = OsStr::new("unix:path=/run/user/1000/bus");
        assert_eq!(safe_env_value(dbus), Some(dbus));
        assert_eq!(safe_dbus_address(dbus), Some(dbus));
        for bad in [
            b"".as_slice(),
            b"unix:path=/tmp/\0bad",
            b"unix:path=/tmp/\nbad",
            b"unix:path=/tmp/\x7fbad",
        ] {
            assert_eq!(safe_env_value(OsStr::from_bytes(bad)), None, "bad={bad:?}");
            assert_eq!(safe_dbus_address(OsStr::from_bytes(bad)), None, "bad={bad:?}");
        }
        for bad_transport in [
            "tcp:host=127.0.0.1,port=1234",
            "autolaunch:",
            "nonce-tcp:host=127.0.0.1,port=1234",
        ] {
            assert_eq!(safe_dbus_address(OsStr::new(bad_transport)), None);
        }
    }

    #[test]
    fn resolve_executable_in_requires_valid_absolute_or_sanitized_bare_binary() {
        let dir = TempDir::new("resolve-guard");
        let exec_file = dir.0.join("probe-tool");
        fs::write(&exec_file, b"").expect("write exec file");
        fs::set_permissions(&exec_file, fs::Permissions::from_mode(0o755)).expect("chmod exec");
        let plain_file = dir.0.join("plain-file");
        fs::write(&plain_file, b"").expect("write plain file");
        fs::set_permissions(&plain_file, fs::Permissions::from_mode(0o644)).expect("chmod plain");

        assert_eq!(
            resolve_executable_in("probe-tool", dir.0.as_os_str()),
            Some(exec_file.clone())
        );
        assert_eq!(
            resolve_executable_in(&exec_file.to_string_lossy(), OsStr::new("")),
            Some(exec_file)
        );
        assert_eq!(
            resolve_executable_in(&plain_file.to_string_lossy(), dir.0.as_os_str()),
            None
        );
        for bad in ["", ".", "..", "./probe-tool", "sub/probe-tool", "probe-tool\0"] {
            assert_eq!(resolve_executable_in(bad, dir.0.as_os_str()), None, "bad={bad:?}");
        }
    }

    #[test]
    fn find_in_path_in_rejects_invalid_names_and_non_absolute_segments() {
        let dir = TempDir::new("path-guard");
        let exec_file = dir.0.join("probe-tool");
        fs::write(&exec_file, b"").expect("write exec file");
        fs::set_permissions(&exec_file, fs::Permissions::from_mode(0o755)).expect("chmod exec");
        let plain_file = dir.0.join("plain-file");
        fs::write(&plain_file, b"").expect("write plain file");
        fs::set_permissions(&plain_file, fs::Permissions::from_mode(0o644)).expect("chmod plain");
        let sub_dir = dir.0.join("exec-dir");
        fs::create_dir(&sub_dir).expect("mkdir sub_dir");
        fs::set_permissions(&sub_dir, fs::Permissions::from_mode(0o755)).expect("chmod sub_dir");

        assert!(find_in_path_in("probe-tool", dir.0.as_os_str()));
        assert!(!find_in_path_in("plain-file", dir.0.as_os_str()));
        assert!(!find_in_path_in("exec-dir", dir.0.as_os_str()));

        for invalid in ["", ".", "..", "a/b", "/probe-tool", "probe-tool\0"] {
            assert!(!find_in_path_in(invalid, dir.0.as_os_str()), "invalid={invalid:?}");
        }
        assert!(!find_in_path_in("probe-tool", OsStr::new("")));
        assert!(!find_in_path_in("probe-tool", OsStr::new(":::")));

        // Build a relative path that genuinely resolves to `dir` on disk to prove rejection
        // comes from the non-absolute segment guard rather than a missing file.
        let cwd = env::current_dir().expect("cwd");
        let mut rel_dir = PathBuf::new();
        for _ in cwd.components() {
            rel_dir.push("..");
        }
        for comp in dir.0.components() {
            if !matches!(comp, Component::RootDir) {
                rel_dir.push(comp);
            }
        }
        assert!(!rel_dir.is_absolute());
        assert!(rel_dir.join("probe-tool").is_file());
        assert!(!find_in_path_in("probe-tool", rel_dir.as_os_str()));

        let mixed = env::join_paths([
            OsStr::new(""),
            rel_dir.as_os_str(),
            OsStr::new("."),
            dir.0.as_os_str(),
            OsStr::new(""),
        ])
        .expect("join PATH segments");
        assert!(find_in_path_in("probe-tool", &mixed));
    }
}
