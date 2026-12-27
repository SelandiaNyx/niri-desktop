//! Isolated nested-compositor authorization gate for Wayland virtual input injection.
//!
//! - **What this file owns**: `is_isolated_wayland_probe_authorized`,
//!   `is_active_wayland_display_nested_niri`, socket discovery with `is_socket()` validation
//!   and stale-socket skipping, and bounded `64 KiB` Niri `Outputs` JSON verification.
//! - **Explicitly does NOT touch**: Wayland virtual pointer/keyboard protocol requests
//!   (`driver.rs`) or XKB keymap allocation (`keymap.rs`).
//! - **Safety invariant**: Fail-closed whenever a reachable Niri socket reports physical DRM
//!   outputs (`DP-*`, `HDMI-*`, `eDP-*`) or malformed/oversized responses.

use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::FileTypeExt;
use std::os::unix::net::UnixStream as StdUnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use niridesk_design::tokens::is_bidi_format_char;

/// Hard cap on the Niri `"Outputs"` IPC response read during nested-output verification.
pub(super) const MAX_NIRI_OUTPUTS_RESPONSE_BYTES: u64 = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SocketProbeResult {
    NestedOnly,
    HasPhysicalOrInvalid,
    Unreachable,
}

pub(super) fn is_probe_authorized_with(
    allow_wayland: Option<&str>,
    private_probe: Option<&str>,
    is_nested: impl FnOnce() -> bool,
) -> bool {
    if allow_wayland == Some("1") || private_probe == Some("1") {
        return true;
    }
    is_nested()
}

/// Check whether live Wayland virtual input injection is safely authorized in the current environment.
pub fn is_isolated_wayland_probe_authorized() -> bool {
    let allow = std::env::var("NIRIDESK_MONKEY_ALLOW_WAYLAND_INPUT").ok();
    let priv_probe = std::env::var("NIRIDESK_PRIVATE_PROBE").ok();
    is_probe_authorized_with(
        allow.as_deref(),
        priv_probe.as_deref(),
        is_active_wayland_display_nested_niri,
    )
}

pub(super) fn verify_nested_niri_outputs_json(line: &str) -> bool {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(line) else {
        return false;
    };
    let Some(outputs_obj) = val
        .get("Ok")
        .and_then(|ok| ok.get("Outputs"))
        .and_then(serde_json::Value::as_object)
    else {
        return false;
    };

    !outputs_obj.is_empty()
        && outputs_obj.keys().all(|name| {
            if name.chars().any(|c| c.is_control() || is_bidi_format_char(c)) {
                return false;
            }
            let lower = name.to_ascii_lowercase();
            lower.starts_with("winit") || lower.starts_with("headless")
        })
}

fn is_unreachable_io_error(err: &io::Error) -> bool {
    // Only `ConnectionRefused` / `NotFound` unambiguously mean no listening endpoint exists.
    // `ConnectionReset`, `BrokenPipe`, `TimedOut`, `WouldBlock`, and EOF stay fail-closed
    // (`HasPhysicalOrInvalid`) so a live physical compositor dropping or resetting our probe
    // cannot be skipped in favor of a later nested socket candidate.
    matches!(
        err.kind(),
        io::ErrorKind::ConnectionRefused | io::ErrorKind::NotFound
    )
}

pub(super) fn probe_niri_outputs_on_socket(niri_sock: &Path) -> SocketProbeResult {
    let stream = match StdUnixStream::connect(niri_sock) {
        Ok(stream) => stream,
        Err(err)
            if matches!(
                err.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
            ) =>
        {
            // A live listener with a saturated backlog or timed-out handshake must fail closed.
            return SocketProbeResult::HasPhysicalOrInvalid;
        }
        Err(_) => return SocketProbeResult::Unreachable,
    };
    if stream
        .set_read_timeout(Some(Duration::from_millis(120)))
        .is_err()
        || stream
            .set_write_timeout(Some(Duration::from_millis(120)))
            .is_err()
    {
        return SocketProbeResult::HasPhysicalOrInvalid;
    }
    let mut stream = stream;
    if let Err(err) = stream
        .write_all(b"\"Outputs\"\n")
        .and_then(|()| stream.flush())
    {
        return if is_unreachable_io_error(&err) {
            SocketProbeResult::Unreachable
        } else {
            SocketProbeResult::HasPhysicalOrInvalid
        };
    }

    let mut reader = BufReader::new(stream).take(MAX_NIRI_OUTPUTS_RESPONSE_BYTES + 1);
    let mut line = String::new();
    let read_len = match reader.read_line(&mut line) {
        Ok(len) => len,
        Err(err) => {
            return if is_unreachable_io_error(&err) {
                SocketProbeResult::Unreachable
            } else {
                SocketProbeResult::HasPhysicalOrInvalid
            };
        }
    };
    if read_len == 0 || line.len() as u64 > MAX_NIRI_OUTPUTS_RESPONSE_BYTES {
        return SocketProbeResult::HasPhysicalOrInvalid;
    }

    if verify_nested_niri_outputs_json(&line) {
        SocketProbeResult::NestedOnly
    } else {
        SocketProbeResult::HasPhysicalOrInvalid
    }
}

#[cfg(test)]
pub(super) fn verify_nested_niri_outputs_on_socket(niri_sock: &Path) -> bool {
    matches!(
        probe_niri_outputs_on_socket(niri_sock),
        SocketProbeResult::NestedOnly
    )
}

pub(super) fn check_socket_candidates(candidates: &[PathBuf]) -> bool {
    for niri_sock in candidates {
        match probe_niri_outputs_on_socket(niri_sock) {
            SocketProbeResult::Unreachable => continue,
            SocketProbeResult::NestedOnly => return true,
            SocketProbeResult::HasPhysicalOrInvalid => return false,
        }
    }
    false
}

/// Inspect Niri IPC sockets corresponding to `$WAYLAND_DISPLAY` to verify whether all outputs
/// on that Wayland display are virtual nested outputs (`winit*` / `headless*`) rather than
/// physical DRM connectors (`DP-*`, `HDMI-*`, `eDP-*`).
pub fn is_active_wayland_display_nested_niri() -> bool {
    let Some(wl_display) = std::env::var("WAYLAND_DISPLAY")
        .ok()
        .filter(|s| !s.trim().is_empty())
    else {
        return false;
    };

    let candidates = find_niri_sockets_for_wayland_display(&wl_display);
    check_socket_candidates(&candidates)
}

fn is_unix_socket_path(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_socket())
}

pub(super) fn find_niri_sockets_for_wayland_display(wl_display: &str) -> Vec<PathBuf> {
    if wl_display.is_empty()
        || wl_display == "."
        || wl_display.contains("..")
        || wl_display.contains(['/', '\\', '\0'])
    {
        return Vec::new();
    }
    let prefix = format!("niri.{wl_display}.");

    let mut candidates = Vec::new();
    if let Some(env_sock) = std::env::var_os("NIRI_SOCKET")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        let fname = env_sock
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        if fname.starts_with(&prefix) && fname.ends_with(".sock") && is_unix_socket_path(&env_sock) {
            candidates.push(env_sock);
        }
    }

    let Some(runtime_dir) = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    else {
        return candidates;
    };
    let Ok(entries) = fs::read_dir(&runtime_dir) else {
        return candidates;
    };

    let mut discovered = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if name_str.starts_with(&prefix) && name_str.ends_with(".sock") {
            let path = entry.path();
            if is_unix_socket_path(&path) && !candidates.contains(&path) {
                discovered.push(path);
            }
        }
    }
    discovered.sort();
    candidates.extend(discovered);
    candidates
}
