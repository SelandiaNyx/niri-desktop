//! Direct synchronous `$NIRI_SOCKET` Unix-socket IPC fast-path with bounded `niri msg -j`
//! subprocess fallback and guaranteed child reap + reader thread join.
//!
//! ## Safety Boundary
//! - All socket reads and subprocess stdout reads are capped at [`MAX_NIRI_JSON_BYTES`] (`4 MiB`).
//! - Socket read/write timeouts are bounded to [`NIRI_IPC_TIMEOUT`] (`2s`).
//! - Subprocess fallback uses an RAII [`ChildReapGuard`] so early returns can never leave zombies.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

pub(super) const NIRI_IPC_TIMEOUT: Duration = Duration::from_secs(2);
pub(super) const MAX_NIRI_JSON_BYTES: usize = 4 * 1024 * 1024;
const CLI_TIMEOUT: Duration = Duration::from_secs(3);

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
        run_niri_msg_json(&["msg", "-j", cli_subcmd])
    };

    (
        fetch("Outputs", "outputs"),
        fetch("Workspaces", "workspaces"),
        fetch("Windows", "windows"),
    )
}

/// RAII guard ensuring a spawned fallback `niri` child is killed and reaped on any early return.
struct ChildReapGuard {
    child: Option<Child>,
}

impl ChildReapGuard {
    fn new(child: Child) -> Self {
        Self { child: Some(child) }
    }

    fn as_mut(&mut self) -> Option<&mut Child> {
        self.child.as_mut()
    }

    fn kill_and_reap(&mut self) {
        if let Some(mut c) = self.child.take() {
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

fn run_niri_msg_json(args: &[&str]) -> Option<String> {
    let child = Command::new("niri")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut guard = ChildReapGuard::new(child);
    let stdout = guard.as_mut()?.stdout.take()?;

    let reader = thread::Builder::new()
        .name("niridesk-capture-niri".to_string())
        .spawn(move || -> std::io::Result<Vec<u8>> {
            let mut buf = Vec::new();
            stdout
                .take((MAX_NIRI_JSON_BYTES + 1) as u64)
                .read_to_end(&mut buf)?;
            Ok(buf)
        })
        .ok()?;

    let deadline = Instant::now() + CLI_TIMEOUT;
    let status = loop {
        match guard.as_mut()?.try_wait() {
            Ok(Some(st)) => {
                guard.disarm();
                break st;
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    guard.kill_and_reap();
                    let _ = reader.join();
                    return None;
                }
                thread::sleep(Duration::from_millis(15));
            }
            Err(_) => {
                guard.kill_and_reap();
                let _ = reader.join();
                return None;
            }
        }
    };

    // Always join the stdout reader even when `niri msg` exits non-zero.
    let bytes = reader.join().ok()?.ok()?;
    if !status.success() || bytes.len() > MAX_NIRI_JSON_BYTES {
        return None;
    }
    String::from_utf8(bytes).ok()
}
