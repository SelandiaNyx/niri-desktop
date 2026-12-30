//! Unix endpoints for isolated desktop tests. Environment flags express intent
//! only. Require a single private session bus, a live Wayland socket and the
//! matching Niri IPC peer. The caller must still verify the compositor outputs
//! and D-Bus service owners before issuing any synthetic input or notifications.
//! Never scan nearby sockets, create files or fall back to the user's bus.

use std::env;
use std::fs;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::os::unix::net::UnixStream;
use std::path::Path;

use rustix::net::{
    AddressFamily, SocketAddrUnix, SocketFlags, SocketType, connect, socket_with,
    sockopt::socket_peercred,
};

use crate::sockets::is_safe_base_dir;
use crate::{effective_uid, real_uid};

fn private_dir(dir: &Path) -> bool {
    let uid = real_uid();
    effective_uid() == uid
        && is_safe_base_dir(dir, uid, true)
        && fs::canonicalize(dir).is_ok_and(|real| real.as_os_str() == dir.as_os_str())
}

fn owned_socket(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_socket() && m.uid() == real_uid())
}

/// Encode only the known filesystem pathname. This matches the literal
/// alphabet of zbus UnixSocket::File. Never decode a caller-supplied address
/// or normalize alternate separators, so a second transport cannot be hidden.
fn encoded_path(path: &Path) -> String {
    let mut encoded = String::new();
    for &byte in path.as_os_str().as_encoded_bytes() {
        if byte.is_ascii_alphanumeric() || b"/._-*\\".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02x}"));
        }
    }
    encoded
}

/// Accept only the launcher's literal path. In particular no percent decoding,
/// duplicate parameters, TCP alternatives, abstract names or implicit fallback.
/// A dbus-daemon-generated GUID is the only optional suffix.
fn valid_bus(runtime: &Path, addr: &str) -> bool {
    let Some(spec) = addr.strip_prefix("unix:path=") else {
        return false;
    };
    let path = match spec.split_once(',') {
        Some((path, tail))
            if tail
                .strip_prefix("guid=")
                .is_some_and(|id| id.len() == 32 && id.bytes().all(|c| c.is_ascii_hexdigit())) =>
        {
            path
        }
        Some(_) => return false,
        None => spec,
    };
    let Some(leaf) = Path::new(path)
        .parent()
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())
    else {
        return false;
    };
    if !leaf.strip_prefix("niridesk-probe.").is_some_and(|token| {
        (8..=32).contains(&token.len()) && token.bytes().all(|c| c.is_ascii_alphanumeric())
    }) {
        return false;
    }
    let private = runtime.join(leaf);
    let socket = private.join("bus");
    encoded_path(&socket) == path
        && private_dir(runtime)
        && private_dir(&private)
        && owned_socket(&socket)
}

/// Both Shell and the stress client must use the same private bus. An explicit
/// CLI address may narrow the selection but never authorize a different bus.
pub fn session_bus(explicit: Option<&str>) -> Option<String> {
    if env::var("NIRIDESK_PRIVATE_PROBE").as_deref() != Ok("1") {
        return None;
    }
    let runtime = env::var_os("XDG_RUNTIME_DIR")?;
    let addr = env::var("DBUS_SESSION_BUS_ADDRESS").ok()?;
    (explicit.is_none_or(|given| given == addr) && valid_bus(Path::new(&runtime), &addr))
        .then_some(addr)
}

/// Only a display basename in the launcher's private runtime directory is legal.
pub fn display_name_allowed(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.contains("..")
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn open_peer(path: &Path) -> Option<(UnixStream, i32)> {
    if !owned_socket(path) {
        return None;
    }
    // A saturated socket queue must not hang the suite before its first timeout.
    let fd = socket_with(
        AddressFamily::UNIX,
        SocketType::STREAM,
        SocketFlags::NONBLOCK | SocketFlags::CLOEXEC,
        None,
    )
    .ok()?;
    connect(&fd, &SocketAddrUnix::new(path).ok()?).ok()?;
    let peer = socket_peercred(&fd).ok()?;
    let pid = peer.pid.as_raw_pid();
    if peer.uid.as_raw() != real_uid() || pid <= 0 {
        return None;
    }
    let stream = UnixStream::from(fd);
    stream.set_nonblocking(false).ok()?;
    Some((stream, pid))
}

/// Live descriptors, never just pathnames. Passing the checked display socket
/// to libwayland avoids reconnecting through a replaced pathname or inherited FD.
pub struct DisplayPeers {
    pub wayland: UnixStream,
    pub niri: UnixStream,
    pub pid: i32,
}

fn pair(runtime: &Path, display: &str, niri: &Path) -> Option<DisplayPeers> {
    if !display_name_allowed(display) || !private_dir(runtime) {
        return None;
    }
    let (wayland, pid) = open_peer(&runtime.join(display))?;
    let expected = runtime.join(format!("niri.{display}.{pid}.sock"));
    if niri.as_os_str() != expected.as_os_str() {
        return None;
    }
    let (niri, ipc_pid) = open_peer(&expected)?;
    (pid == ipc_pid).then_some(DisplayPeers { wayland, niri, pid })
}

/// Reject inherited Wayland sockets. A verified IPC path for another compositor
/// must never grant access to the display receiving virtual input.
pub fn display_peers() -> Option<DisplayPeers> {
    session_bus(None)?;
    if env::var_os("WAYLAND_SOCKET").is_some() {
        return None;
    }
    pair(
        Path::new(&env::var_os("XDG_RUNTIME_DIR")?),
        &env::var("WAYLAND_DISPLAY").ok()?,
        Path::new(&env::var_os("NIRI_SOCKET")?),
    )
}

#[cfg(test)]
mod tests;
