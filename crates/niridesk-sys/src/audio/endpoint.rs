//! Local PulseAudio and PipeWire connection gate. A Unix socket can be
//! held only by the service manager. Connecting to that socket, even for an
//! inventory query, would boot an inactive daemon. Require a matching open
//! listener in a live same-UID sound server before constructing a client.
//! Never inspect another process's command line or environment.

use std::ffi::CString;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

use crate::fs_safe::{effective_uid, read_bytes_bounded_strict};
use crate::polkit::trusted_executable;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Protocol {
    Pulse,
    PipeWire,
}

impl Protocol {
    fn accepts(self, name: &[u8]) -> bool {
        match self {
            Self::Pulse => matches!(name, b"pipewire-pulse" | b"pulseaudio" | b"pipewire"),
            Self::PipeWire => name == b"pipewire",
        }
    }

    fn path(self) -> Option<PathBuf> {
        let runtime = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?);
        let root = fs::symlink_metadata(&runtime).ok()?;
        if !runtime.is_absolute()
            || !root.is_dir()
            || root.uid() != effective_uid()
            || root.mode() & 0o077 != 0
            || runtime.components().any(|c| c == Component::ParentDir)
            || runtime
                .as_os_str()
                .as_bytes()
                .iter()
                .any(u8::is_ascii_control)
        {
            return None;
        }
        match self {
            Self::Pulse => {
                let dir = runtime.join("pulse");
                let meta = fs::symlink_metadata(&dir).ok()?;
                if !meta.is_dir() || meta.uid() != effective_uid() || meta.mode() & 0o022 != 0 {
                    return None;
                }
                let path = dir.join("native");
                // The client receives a descriptor path, never a raw server
                // list. A custom remote must not be silently redirected here.
                let mut local = std::ffi::OsString::from("unix:");
                local.push(&path);
                if std::env::var_os("PULSE_SERVER").is_some_and(|v| !v.is_empty() && v != local)
                    || std::env::var_os("PULSE_RUNTIME_PATH").is_some_and(|v| Path::new(&v) != dir)
                {
                    return None;
                }
                Some(path)
            }
            Self::PipeWire => {
                if std::env::var_os("PIPEWIRE_RUNTIME_DIR")
                    .is_some_and(|v| Path::new(&v) != runtime)
                {
                    return None;
                }
                let remote =
                    std::env::var_os("PIPEWIRE_REMOTE").unwrap_or_else(|| "pipewire-0".into());
                let name = remote.to_str()?;
                if name.is_empty()
                    || name.len() > 96
                    || matches!(name, "." | "..")
                    || !name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
                {
                    return None;
                }
                Some(runtime.join(name))
            }
        }
    }
}

// The kernel formats /proc/net/unix as seven scalar columns followed by
// a path that may itself contain spaces. Use the listening socket's inode,
// which differs from the filesystem inode returned by stat(path).
fn listener(table: &[u8], socket: &Path) -> Option<u64> {
    let mut result = None;
    for line in table.split(|&b| b == b'\n') {
        let Some(prefix) = line.strip_suffix(socket.as_os_str().as_bytes()) else {
            continue;
        };
        if !prefix.ends_with(b" ") {
            continue;
        }
        let Ok(header) = std::str::from_utf8(prefix) else {
            continue;
        };
        let mut fields = header.split_ascii_whitespace();
        let flags = fields.nth(3)?;
        let socket_type = fields.next()?;
        let state = fields.next()?;
        let inode = fields.next()?;
        if fields.next().is_some() || flags != "00010000" || socket_type != "0001" || state != "01"
        {
            continue;
        }
        let id = inode.parse::<u64>().ok()?;
        if id == 0 || result.replace(id).is_some() {
            return None;
        }
    }
    result
}

#[derive(Clone, PartialEq, Eq)]
struct Lease {
    path: PathBuf,
    socket: (u64, u64),
    pid: PathBuf,
    process: (u64, u64),
    fd: PathBuf,
    listener: PathBuf,
    image: (u64, u64),
}

fn id(m: &fs::Metadata) -> (u64, u64) {
    (m.dev(), m.ino())
}

impl Lease {
    fn live(&self, uid: u32) -> bool {
        fs::symlink_metadata(&self.path)
            .is_ok_and(|m| m.file_type().is_socket() && m.uid() == uid && id(&m) == self.socket)
            && fs::symlink_metadata(&self.pid)
                .is_ok_and(|m| m.is_dir() && m.uid() == uid && id(&m) == self.process)
            && fs::metadata(self.pid.join("exe")).is_ok_and(|m| id(&m) == self.image)
            && fs::read_link(&self.fd).is_ok_and(|v| v == self.listener)
    }
}

fn discover(
    root: &Path,
    protocol: Protocol,
    path: &Path,
    uid: u32,
    trust: impl Fn(&Path) -> bool,
) -> Option<Lease> {
    let socket = fs::symlink_metadata(path).ok()?;
    if !socket.file_type().is_socket() || socket.uid() != uid {
        return None;
    }
    let table =
        read_bytes_bounded_strict(&root.join("self/net/unix"), 2 * 1024 * 1024, true).ok()?;
    let inode = listener(&table, path)?;
    let expected = PathBuf::from(format!("socket:[{inode}]"));
    for entry in fs::read_dir(root).ok()?.take(65536).flatten() {
        if entry.file_name().to_string_lossy().parse::<u32>().is_err() {
            continue;
        }
        let pid = entry.path();
        let Ok(meta) = fs::symlink_metadata(&pid) else {
            continue;
        };
        if !meta.is_dir() || meta.uid() != uid {
            continue;
        }
        let Ok(comm) = read_bytes_bounded_strict(&pid.join("comm"), 256, true) else {
            continue;
        };
        if !protocol.accepts(comm.strip_suffix(b"\n").unwrap_or(&comm)) {
            continue;
        }
        let Ok(exe) = fs::read_link(pid.join("exe")) else {
            continue;
        };
        if !exe.is_absolute()
            || !exe
                .file_name()
                .is_some_and(|n| protocol.accepts(n.as_bytes()))
            || !trust(&exe)
        {
            continue;
        }
        let image = fs::symlink_metadata(exe).ok()?;
        let Ok(fds) = fs::read_dir(pid.join("fd")) else {
            continue;
        };
        for fd in fds.take(8192).flatten() {
            if !fs::read_link(fd.path()).is_ok_and(|v| v == expected) {
                continue;
            }
            let lease = Lease {
                path: path.to_owned(),
                socket: id(&socket),
                pid: pid.clone(),
                process: id(&meta),
                fd: fd.path(),
                listener: expected.clone(),
                image: id(&image),
            };
            if lease.live(uid) {
                return Some(lease);
            }
        }
    }
    None
}

fn active(protocol: Protocol) -> io::Result<Lease> {
    // On volume-key repeats check only the pinned identities. Do not rescan
    // all same-UID tasks for each press, or keep a background polling thread.
    static PULSE: Mutex<Option<Lease>> = Mutex::new(None);
    static PIPEWIRE: Mutex<Option<Lease>> = Mutex::new(None);
    let cache = match protocol {
        Protocol::Pulse => &PULSE,
        Protocol::PipeWire => &PIPEWIRE,
    };
    let path = protocol.path().ok_or(io::ErrorKind::NotConnected)?;
    let uid = effective_uid();
    let cached = cache.lock().ok().and_then(|v| v.clone());
    if let Some(lease) = cached
        && lease.path == path
        && lease.live(uid)
    {
        return Ok(lease);
    }
    let lease = discover(Path::new("/proc"), protocol, &path, uid, trusted_executable)
        .ok_or(io::ErrorKind::NotConnected)?;
    if let Ok(mut slot) = cache.lock() {
        *slot = Some(lease.clone());
    }
    Ok(lease)
}

pub(super) struct PulseAddress {
    // Linux O_PATH pins the actual socket inode, not the reusable text
    // path. Keep it alive for the full lifetime of the native context.
    _socket: fs::File,
    address: CString,
    lease: Lease,
}

impl PulseAddress {
    fn from_lease(lease: Lease) -> io::Result<Self> {
        use std::os::fd::AsRawFd;
        // Use the same no-symlink, close-on-exec descriptor policy as
        // native PipeWire clients. The descriptor stays in this process.
        let socket = fs::File::from(pipewire::pin(&lease.path, lease.socket)?);
        if !lease.live(effective_uid()) {
            return Err(io::ErrorKind::NotConnected.into());
        }
        let address = CString::new(format!("unix:/proc/self/fd/{}", socket.as_raw_fd()))
            .map_err(io::Error::other)?;
        Ok(Self {
            _socket: socket,
            address,
            lease,
        })
    }
    pub(super) fn server_key(&self) -> super::routing::ServerKey {
        [self.lease.process, self.lease.socket, self.lease.image]
    }

    /// A server may have exited during pa_threaded_mainloop_start. Require
    /// the exact same owner, process image, fd and socket before connecting.
    pub(super) fn verified(&self) -> Option<&std::ffi::CStr> {
        self.lease
            .live(effective_uid())
            .then_some(self.address.as_c_str())
    }
}

pub(super) fn pulse_address() -> io::Result<PulseAddress> {
    PulseAddress::from_lease(active(Protocol::Pulse)?)
}

mod pipewire;
pub(crate) use pipewire::PipeWireServer;

#[cfg(test)]
mod tests;
