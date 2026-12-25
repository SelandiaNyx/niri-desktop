//! Direct synchronous `$NIRI_SOCKET` Unix-socket IPC fast-path with bounded `niri msg -j`
//! subprocess fallback and guaranteed child reap + reader thread join.
//!
//! ## Safety Boundary
//! - All socket reads and subprocess stdout reads are capped at [`MAX_NIRI_JSON_BYTES`] (`4 MiB`).
//! - Socket read/write timeouts are bounded to [`NIRI_IPC_TIMEOUT`] (`2s`).
//! - Variant/subcommand tokens reject leading `-`, control/Bidi chars, and non-identifier bytes
//!   (prevents IPC frame and CLI flag injection; clap rejects `--` before subcommands).
//! - Subprocess fallback uses `.process_group(0)` and an RAII [`ChildReapGuard`] so early returns
//!   or timeouts kill the entire process group and never leave zombies or deadlocked pipe readers.
//! - Diagnostic error strings are stripped of ANSI CSI, invisible/Bidi format chars, and control
//!   characters.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

pub(super) const NIRI_IPC_TIMEOUT: Duration = Duration::from_secs(2);
pub(super) const MAX_NIRI_JSON_BYTES: usize = 4 * 1024 * 1024;
const CLI_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_IPC_ERROR_CHARS: usize = 256;

/// Returns `true` for invisible Unicode format/Bidi scalars that can spoof terminal or UI text.
const fn is_bidi_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Strip ANSI CSI escapes, invisible Unicode format/Bidi chars, and control characters from
/// single-line IPC/CLI diagnostic strings, collapsing whitespace runs and capping length to
/// `max_chars`.
pub(super) fn sanitize_ipc_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_chars));
    let mut chars = raw.chars().peekable();
    let mut pending_space = false;
    let mut count = 0_usize;

    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            if chars.peek() == Some(&'[') {
                let _ = chars.next();
                for seq_ch in chars.by_ref() {
                    if ('@'..='~').contains(&seq_ch) {
                        break;
                    }
                }
            }
            continue;
        }
        if is_bidi_format_char(ch) {
            continue;
        }
        if ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if ch.is_control() {
            continue;
        }
        if pending_space {
            if count + 1 >= max_chars {
                break;
            }
            out.push(' ');
            count += 1;
            pending_space = false;
        }
        if count >= max_chars {
            break;
        }
        out.push(ch);
        count += 1;
    }
    out
}

/// Validate a Niri `$NIRI_SOCKET` IPC variant identifier (prevents JSON frame injection).
pub(super) fn is_safe_niri_variant(variant: &str) -> bool {
    !variant.is_empty()
        && variant.len() <= 64
        && !variant.starts_with('-')
        && variant
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Validate a `niri msg -j <subcmd>` subcommand token (prevents flag injection where clap rejects `--`).
pub(super) fn is_safe_niri_subcmd(subcmd: &str) -> bool {
    !subcmd.is_empty()
        && subcmd.len() <= 64
        && !subcmd.starts_with('-')
        && subcmd
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Unwrap a raw Niri `$NIRI_SOCKET` response envelope (`{"Ok": {"<variant>": <inner>}}`)
/// and return the serialized `<inner>` JSON string matching `niri msg -j <cmd>`.
pub(super) fn unwrap_niri_variant_json(raw_line: &str, variant: &str) -> Option<String> {
    let parsed: Value = serde_json::from_str(raw_line.trim()).ok()?;
    let obj = parsed.as_object()?;
    if obj.contains_key("Err") {
        return None;
    }
    let ok = obj.get("Ok")?.as_object()?;
    let inner = ok.get(variant)?;
    serde_json::to_string(inner).ok()
}

/// Query a single top-level Niri IPC variant (`"Outputs"`, `"Workspaces"`, `"Windows"`) directly
/// over a Unix domain socket without spawning a subprocess.
pub(super) fn query_niri_socket_variant(socket_path: &Path, variant: &str) -> Option<String> {
    if socket_path.as_os_str().is_empty() || !is_safe_niri_variant(variant) {
        return None;
    }
    let mut stream = UnixStream::connect(socket_path).ok()?;
    let _ = stream.set_read_timeout(Some(NIRI_IPC_TIMEOUT));
    let _ = stream.set_write_timeout(Some(NIRI_IPC_TIMEOUT));

    let req = format!("\"{variant}\"\n");
    stream.write_all(req.as_bytes()).ok()?;
    stream.flush().ok()?;

    let mut reader = BufReader::new(stream).take((MAX_NIRI_JSON_BYTES + 1) as u64);
    let mut raw_line = Vec::new();
    let n = reader.read_until(b'\n', &mut raw_line).ok()?;
    if n == 0 || raw_line.len() > MAX_NIRI_JSON_BYTES {
        return None;
    }
    let line = String::from_utf8(raw_line).ok()?;
    unwrap_niri_variant_json(&line, variant)
}

/// Fetch live `(outputs, workspaces, windows)` JSON payloads preferring direct `$NIRI_SOCKET`
/// IPC (zero process forks) and falling back per-variant to bounded `niri msg -j`.
pub(super) fn fetch_live_niri_jsons() -> (Option<String>, Option<String>, Option<String>) {
    let sock_path = std::env::var_os("NIRI_SOCKET")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from);

    let fetch = |variant: &str, cli_subcmd: &str| -> Option<String> {
        if let Some(ref sock) = sock_path
            && let Some(json) = query_niri_socket_variant(sock, variant)
        {
            return Some(json);
        }
        run_niri_msg_json(cli_subcmd)
    };

    (
        fetch("Outputs", "outputs"),
        fetch("Workspaces", "workspaces"),
        fetch("Windows", "windows"),
    )
}

/// RAII guard ensuring a spawned fallback `niri` child (and its process group) is killed and reaped
/// on any early return, timeout, or unwind.
pub(super) struct ChildReapGuard {
    child: Option<Child>,
}

impl ChildReapGuard {
    pub(super) fn new(child: Child) -> Self {
        Self { child: Some(child) }
    }

    fn as_mut(&mut self) -> Option<&mut Child> {
        self.child.as_mut()
    }

    fn kill_and_reap(&mut self) {
        if let Some(mut c) = self.child.take() {
            if let Ok(pid) = libc::pid_t::try_from(c.id())
                && pid > 0
            {
                // SAFETY: Child was spawned with `.process_group(0)` and `wait()` has not yet
                // completed, so `pid` is still owned as a running/zombie process group leader
                // and cannot be recycled. `-pid` targets only that isolated process group.
                unsafe {
                    libc::kill(-pid, libc::SIGKILL);
                }
            }
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    fn disarm(&mut self) {
        self.child = None;
    }
}

impl Drop for ChildReapGuard {
    fn drop(&mut self) {
        self.kill_and_reap();
    }
}

fn run_niri_msg_json(subcmd: &str) -> Option<String> {
    run_niri_cli_bounded("niri", subcmd, CLI_TIMEOUT, MAX_NIRI_JSON_BYTES).ok()
}

pub(super) fn run_niri_cli_bounded(
    program: &str,
    subcmd: &str,
    timeout: Duration,
    max_bytes: usize,
) -> Result<String, String> {
    let safe_prog = sanitize_ipc_text(program, 64);
    if program.is_empty() || program.starts_with('-') {
        return Err(format!("rejected unsafe command name: {safe_prog}"));
    }
    if !is_safe_niri_subcmd(subcmd) {
        return Err(format!(
            "rejected unsafe subcommand: {}",
            sanitize_ipc_text(subcmd, 64)
        ));
    }

    let child = Command::new(program)
        .args(["msg", "-j", subcmd])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|err| {
            sanitize_ipc_text(
                &format!("failed to spawn {safe_prog}: {err}"),
                MAX_IPC_ERROR_CHARS,
            )
        })?;
    let mut guard = ChildReapGuard::new(child);
    let stdout = guard
        .as_mut()
        .and_then(|c| c.stdout.take())
        .ok_or_else(|| format!("{safe_prog} stdout pipe unavailable"))?;

    let cap_plus_one = (max_bytes as u64).saturating_add(1);
    let reader = thread::Builder::new()
        .name("niridesk-capture-niri".to_string())
        .spawn(move || -> std::io::Result<Vec<u8>> {
            let mut buf = Vec::new();
            stdout.take(cap_plus_one).read_to_end(&mut buf)?;
            Ok(buf)
        })
        .map_err(|err| {
            sanitize_ipc_text(
                &format!("failed to spawn reader for {safe_prog}: {err}"),
                MAX_IPC_ERROR_CHARS,
            )
        })?;

    let deadline = Instant::now().checked_add(timeout);
    let status = loop {
        let poll = match guard.as_mut() {
            Some(c) => c.try_wait(),
            None => return Err(format!("{safe_prog} handle unavailable")),
        };
        match poll {
            Ok(Some(st)) => {
                guard.disarm();
                break st;
            }
            Ok(None) => {
                if deadline.is_some_and(|d| Instant::now() >= d) {
                    guard.kill_and_reap();
                    let _ = reader.join();
                    return Err(format!(
                        "{safe_prog} msg -j {subcmd} timed out after {}ms",
                        timeout.as_millis()
                    ));
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(err) => {
                guard.kill_and_reap();
                let _ = reader.join();
                return Err(sanitize_ipc_text(
                    &format!("{safe_prog} try_wait failed: {err}"),
                    MAX_IPC_ERROR_CHARS,
                ));
            }
        }
    };

    // Always join the stdout reader even when `niri msg` exits non-zero.
    let bytes = reader
        .join()
        .map_err(|_| format!("{safe_prog} stdout reader panicked"))?
        .map_err(|err| {
            sanitize_ipc_text(
                &format!("{safe_prog} stdout read failed: {err}"),
                MAX_IPC_ERROR_CHARS,
            )
        })?;
    if !status.success() {
        return Err(format!(
            "{safe_prog} msg -j {subcmd} exited with status {status}"
        ));
    }
    if bytes.len() > max_bytes {
        return Err(format!(
            "{safe_prog} msg -j {subcmd} exceeded {max_bytes} byte safety limit"
        ));
    }
    String::from_utf8(bytes)
        .map_err(|err| sanitize_ipc_text(&format!("{safe_prog} invalid UTF-8: {err}"), MAX_IPC_ERROR_CHARS))
}
