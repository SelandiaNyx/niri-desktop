//! Bounded async subprocess runner and `PATH` executable lookup for `niridesk-ctl doctor`.
//!
//! - **Owns**: Executable presence check ([`find_in_path`]), non-blocking pipe drain with byte cap
//!   (`drain_async_bounded`), and timeout-bounded subprocess runner ([`run_bounded_cmd`]).
//! - **Does NOT own**: Specific diagnostic probes (`system_probes.rs`, `ipc_probe.rs`), sysfs
//!   topology discovery (`crate::doctor::topology`), PII redaction (`crate::doctor::redact`), or
//!   concurrent report orchestration (`mod.rs`).
//! - **Safety & hardware boundaries**: Caps every subprocess at `3 s` with `LC_ALL=C`, `NO_COLOR=1`,
//!   `Stdio::null()`, `kill_on_drop(true)`, and `256 KiB` per-stream retention while draining excess
//!   bytes to EOF so producers never abort with premature `SIGPIPE`; zero GTK, zero `niridesk-sys`.

use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::process::Command;

const PROBE_TIMEOUT: Duration = Duration::from_secs(3);
pub(in crate::doctor) const MAX_DOCTOR_CMD_STREAM_BYTES: usize = 256 * 1024;

pub(super) fn find_in_path(bin: &str) -> bool {
    let Some(path_var) = env::var_os("PATH") else {
        return false;
    };
    env::split_paths(&path_var).any(|dir| {
        let p = dir.join(bin);
        fs::metadata(&p).is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
    })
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

pub(in crate::doctor) async fn run_bounded_cmd(program: &str, args: &[&str]) -> Result<(bool, String), String> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .env("LC_ALL", "C")
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to execute {program}: {e}"))?;
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let waited = tokio::time::timeout(PROBE_TIMEOUT, async {
        let read_out = async {
            match stdout_pipe {
                Some(pipe) => drain_async_bounded(pipe, MAX_DOCTOR_CMD_STREAM_BYTES)
                    .await
                    .unwrap_or_default(),
                None => Vec::new(),
            }
        };
        let read_err = async {
            match stderr_pipe {
                Some(pipe) => drain_async_bounded(pipe, MAX_DOCTOR_CMD_STREAM_BYTES)
                    .await
                    .unwrap_or_default(),
                None => Vec::new(),
            }
        };
        let (status_res, raw_out, raw_err) = tokio::join!(child.wait(), read_out, read_err);
        status_res.map(|st| (st, raw_out, raw_err))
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
