//! Hardened Polkit (`pkexec`) execution and bounded subprocess I/O helpers for `niridesk-sys`.
//!
//! - **What this file owns**:
//!   - Unified `PkexecError` distinguishing missing `pkexec`, user cancellation (`126`),
//!     agent/exec/auth failure (`127`), timeout, and non-zero command failure.
//!   - Sanitized environment (`env_clear()` + safe `PATH`, `LC_ALL=C`, `NO_COLOR=1`) to eliminate
//!     `LD_*` / `BASH_ENV` / `PYTHON*` / locale injection into privileged wrappers.
//!   - `run_command_output_bounded_sync()` and `run_command_output_bounded_async()` enforcing
//!     timeouts and strict stdout/stderr byte caps (draining excess output so children never stall).
//! - **Explicitly does NOT touch**: Policy definitions, backup staging (`fs_safe.rs`), or UI dialogs.
//! - **Safety invariants**: Always sets `kill_on_drop(true)` on async subprocesses and kills/reaps
//!   timed-out sync children; never invokes a shell implicitly.

pub(crate) mod charge;
mod config;
pub(crate) mod cpu;
pub(crate) mod firewall;
pub(crate) mod greeter;
mod hostname;
pub(crate) mod local_group;
pub(crate) mod printing;
pub(crate) mod profile;
mod sync_capture;
mod trust;
pub(crate) mod usb;
// Only the system Docker route has an authenticated helper channel.
pub(crate) mod container_cpu;
pub(crate) use config::{
    apply_boot, apply_config, apply_config_checked, apply_live_config, config_helper_available,
    remove_dump, submit_firewall, submit_service,
};
pub(crate) use hostname::authorize_hostname;
pub use sync_capture::run_command_output_bounded_sync;
pub(crate) use trust::{trusted_accounts_helper, trusted_executable};

use std::io::{self, Read};
use std::path::Path;
use std::process::{Command as StdCommand, Output, Stdio};
use std::time::{Duration, Instant};

use thiserror::Error;
use tokio::io::AsyncReadExt;
use tokio::process::Command as TokioCommand;

/// Minimal safe `PATH` passed to `pkexec` after `env_clear()`.
pub const SANITIZED_PKEXEC_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/bin:/bin";
/// Default byte ceiling captured from each subprocess pipe (stdout / stderr).
pub const DEFAULT_MAX_OUTPUT_BYTES: usize = 1024 * 1024;

/// Structured error classifying `pkexec` failure modes cleanly without conflating `126` and `127`.
#[derive(Debug, Error)]
pub enum PkexecError {
    #[error("pkexec is not installed in PATH")]
    NotFound,

    #[error("Polkit authentication cancelled or dismissed")]
    Dismissed,

    #[error("Polkit authorization or helper execution failed: {0}")]
    AuthOrExecFailed(String),

    #[error("timed out after {timeout_secs}s while running {label}")]
    TimedOut { timeout_secs: u64, label: String },

    #[error("subprocess I/O error: {0}")]
    Io(#[from] io::Error),

    #[error("{detail}")]
    CommandFailed { code: i32, detail: String },
}

impl PkexecError {
    /// Classify a non-zero `pkexec` exit status distinctly for `126` vs `127` vs other codes.
    pub fn from_exit(code: i32, stderr_trimmed: &str) -> Self {
        match code {
            126 => Self::Dismissed,
            127 => Self::AuthOrExecFailed(if stderr_trimmed.is_empty() {
                "pkexec exited with status 127 (authorization failed or helper/target unavailable)"
                    .into()
            } else {
                stderr_trimmed.to_string()
            }),
            _ => Self::CommandFailed {
                code,
                detail: if stderr_trimmed.is_empty() {
                    format!("pkexec exited with status {code}")
                } else {
                    stderr_trimmed.to_string()
                },
            },
        }
    }
}

/// Locate the authorization helper on the same fixed system search path as the
/// privileged target. A graphical session's PATH may contain user executables.
fn pkexec_path() -> Result<std::path::PathBuf, PkexecError> {
    std::env::split_paths(SANITIZED_PKEXEC_PATH)
        .map(|dir| dir.join("pkexec"))
        .find(|p| trust::check(p, true))
        .ok_or(PkexecError::NotFound)
}

/// Read up to `max_bytes` from `reader` into a `Vec<u8>`, draining any surplus bytes in a fixed
/// 4 KiB heap buffer so the child process does not deadlock on a full pipe.
pub fn read_stream_bounded<R: Read>(mut reader: R, max_bytes: usize) -> Vec<u8> {
    let mut kept = Vec::new();
    let mut chunk = vec![0_u8; 4096];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if kept.len() < max_bytes {
                    let take = (max_bytes - kept.len()).min(n);
                    kept.extend_from_slice(&chunk[..take]);
                }
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    kept
}

/// Async bounded pipe reader that keeps at most `max_bytes` and drains the remainder cleanly.
pub async fn read_async_stream_bounded<R>(reader: R, max_bytes: usize) -> Vec<u8>
where
    R: tokio::io::AsyncRead + Unpin,
{
    try_read_async_stream(reader, max_bytes)
        .await
        .unwrap_or_default()
}

// A valid-looking prefix cannot stand in for the full output on a pipe error.
// Propagate read failures for every command that returns an exit status.
async fn try_read_async_stream<R>(mut reader: R, max_bytes: usize) -> io::Result<Vec<u8>>
where
    R: tokio::io::AsyncRead + Unpin,
{
    let mut kept = Vec::new();
    let mut chunk = vec![0_u8; 4096];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) => break,
            Ok(n) => {
                if kept.len() < max_bytes {
                    let take = (max_bytes - kept.len()).min(n);
                    kept.extend_from_slice(&chunk[..take]);
                }
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
    Ok(kept)
}

/// Kill `child` and wait up to 200 ms for exit without risking an unbounded wait on SUID `pkexec`
/// (`EPERM`) or grandchildren holding pipes open. Returns `true` if the child was reaped.
fn kill_and_reap_bounded(child: &mut std::process::Child) -> bool {
    let _ = child.kill();
    let grace_deadline = Instant::now() + Duration::from_millis(200);
    while Instant::now() < grace_deadline {
        match child.try_wait() {
            Ok(Some(_)) => return true,
            Err(_) => return false,
            Ok(None) => std::thread::sleep(Duration::from_millis(15)),
        }
    }
    false
}

/// Execute an async command with `kill_on_drop(true)`, bounded stdout/stderr, and a hard timeout.
pub async fn run_command_output_bounded_async(
    mut cmd: TokioCommand,
    timeout: Duration,
    max_output_bytes: usize,
    label: &str,
) -> Result<Output, PkexecError> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let wait_fut = Box::pin(async {
        let out_fut = async {
            match stdout_pipe {
                Some(r) => try_read_async_stream(r, max_output_bytes).await,
                None => Ok(Vec::new()),
            }
        };
        let err_fut = async {
            match stderr_pipe {
                Some(r) => try_read_async_stream(r, max_output_bytes).await,
                None => Ok(Vec::new()),
            }
        };
        let (stdout, stderr, status) = tokio::try_join!(out_fut, err_fut, child.wait())?;
        Ok::<Output, io::Error>(Output {
            status,
            stdout,
            stderr,
        })
    });

    match tokio::time::timeout(timeout, wait_fut).await {
        Ok(res) => Ok(res?),
        Err(_) => {
            let _ = child.start_kill();
            if tokio::time::timeout(Duration::from_millis(200), child.wait())
                .await
                .is_err()
            {
                tokio::spawn(async move {
                    let _ = child.wait().await;
                });
            }
            Err(PkexecError::TimedOut {
                timeout_secs: timeout.as_secs().max(1),
                label: label.to_string(),
            })
        }
    }
}

/// Build a sanitized `std::process::Command` for the resolved absolute `pkexec` path.
fn build_pkexec_std_command(pkexec_bin: &Path, args: &[String]) -> StdCommand {
    let mut cmd = StdCommand::new(pkexec_bin);
    cmd.args(args)
        .env_clear()
        .env("PATH", SANITIZED_PKEXEC_PATH)
        .env("LC_ALL", "C")
        .env("NO_COLOR", "1");
    cmd
}

/// Build a sanitized `tokio::process::Command` for the resolved absolute `pkexec` path.
fn build_pkexec_tokio_command(pkexec_bin: &Path, args: &[String]) -> TokioCommand {
    let mut cmd = TokioCommand::new(pkexec_bin);
    cmd.args(args)
        .env_clear()
        .env("PATH", SANITIZED_PKEXEC_PATH)
        .env("LC_ALL", "C")
        .env("NO_COLOR", "1");
    cmd
}

/// Run `pkexec <args...>` synchronously with sanitized environment, timeout, and bounded output.
pub fn run_pkexec_sync(
    args: &[String],
    timeout: Duration,
    label: &str,
) -> Result<Output, PkexecError> {
    let pkexec_bin = pkexec_path()?;
    let out = run_command_output_bounded_sync(
        build_pkexec_std_command(&pkexec_bin, args),
        timeout,
        DEFAULT_MAX_OUTPUT_BYTES,
        label,
    )?;
    Ok(out)
}

/// Run `pkexec <args...>` synchronously and classify non-zero exit statuses (`126` vs `127`).
pub fn run_pkexec_strict_sync(
    args: &[String],
    timeout: Duration,
    label: &str,
) -> Result<Output, PkexecError> {
    let out = run_pkexec_sync(args, timeout, label)?;
    if !out.status.success() {
        let code = out.status.code().unwrap_or(-1);
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(PkexecError::from_exit(code, &stderr));
    }
    Ok(out)
}

/// Run `pkexec <args...>` asynchronously with sanitized environment, timeout, and bounded output.
pub async fn run_pkexec_async(
    args: &[String],
    timeout: Duration,
    label: &str,
) -> Result<Output, PkexecError> {
    let pkexec_bin = pkexec_path()?;
    run_command_output_bounded_async(
        build_pkexec_tokio_command(&pkexec_bin, args),
        timeout,
        DEFAULT_MAX_OUTPUT_BYTES,
        label,
    )
    .await
}

/// Run `pkexec <args...>` asynchronously and classify non-zero exit statuses (`126` vs `127`).
pub async fn run_pkexec_strict_async(
    args: &[String],
    timeout: Duration,
    label: &str,
) -> Result<Output, PkexecError> {
    let out = run_pkexec_async(args, timeout, label).await?;
    if !out.status.success() {
        let code = out.status.code().unwrap_or(-1);
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(PkexecError::from_exit(code, &stderr));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkexec_exit_126_and_127_are_distinct() {
        assert!(matches!(
            PkexecError::from_exit(126, ""),
            PkexecError::Dismissed
        ));
        assert!(matches!(
            PkexecError::from_exit(127, "helper missing"),
            PkexecError::AuthOrExecFailed(msg) if msg.contains("helper missing")
        ));
        assert!(matches!(
            PkexecError::from_exit(2, "bad arg"),
            PkexecError::CommandFailed { code: 2, detail } if detail == "bad arg"
        ));
    }

    #[test]
    fn bounded_stream_reader_caps_memory_and_drains() {
        let payload = vec![b'A'; 20_000];
        let kept = read_stream_bounded(&payload[..], 1024);
        assert_eq!(kept.len(), 1024);
        assert!(kept.iter().all(|&b| b == b'A'));
    }

    #[test]
    fn sync_bounded_command_enforces_timeout() {
        let mut cmd = StdCommand::new("sh");
        cmd.args(["-c", "sleep 5"]);
        let err = run_command_output_bounded_sync(
            cmd,
            Duration::from_millis(80),
            4096,
            "sleep-timeout-test",
        )
        .unwrap_err();
        assert!(matches!(err, PkexecError::TimedOut { .. }));
    }

    #[test]
    fn pkexec_resolution_is_confined_to_the_system_search_path() {
        if let Ok(path) = pkexec_path() {
            assert!(
                std::env::split_paths(SANITIZED_PKEXEC_PATH).any(|dir| path == dir.join("pkexec"))
            );
        }
        for bad in ["", ".", "..", "sub/tool-bin", "tool\0bin"] {
            assert!(crate::cmd_env::resolve_polkit_target(bad).is_none());
        }
    }

    #[test]
    fn build_pkexec_commands_use_resolved_path_and_clean_env() {
        let bin = Path::new("/usr/bin/pkexec");
        let args = vec!["true".to_string()];
        let expected_env = vec![
            ("LC_ALL", Some("C")),
            ("NO_COLOR", Some("1")),
            ("PATH", Some(SANITIZED_PKEXEC_PATH)),
        ];

        let std_cmd = build_pkexec_std_command(bin, &args);
        assert_eq!(std_cmd.get_program(), bin.as_os_str());
        let mut std_envs: Vec<_> = std_cmd
            .get_envs()
            .map(|(k, v)| (k.to_str().unwrap(), v.and_then(|s| s.to_str())))
            .collect();
        std_envs.sort_unstable();
        assert_eq!(std_envs, expected_env);

        let tokio_cmd = build_pkexec_tokio_command(bin, &args);
        assert_eq!(tokio_cmd.as_std().get_program(), bin.as_os_str());
        let mut tokio_envs: Vec<_> = tokio_cmd
            .as_std()
            .get_envs()
            .map(|(k, v)| (k.to_str().unwrap(), v.and_then(|s| s.to_str())))
            .collect();
        tokio_envs.sort_unstable();
        assert_eq!(tokio_envs, expected_env);
    }
}

#[cfg(test)]
mod capture_regressions {
    use super::*;

    #[test]
    fn sync_deadline_covers_pipes_still_held_open_after_direct_child_exits() {
        let mut cmd = StdCommand::new("sh");
        cmd.args(["-c", "sleep 1 & exit 0"]);
        let result =
            run_command_output_bounded_sync(cmd, Duration::from_millis(100), 100, "inherited-pipe");
        assert!(
            matches!(result, Err(PkexecError::TimedOut { .. })),
            "{result:?}"
        );
    }
}
