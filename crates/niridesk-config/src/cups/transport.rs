//! Local-only, bounded HTTP over a pinned Unix socket descriptor. Ignore
//! CUPS_SERVER, client.conf, proxies and all password/certificate stores.
//! Only kernel peer credentials are used. Never follow a redirect, accept
//! ambiguous framing or replay an uncertain change.

use super::{
    Issue, Result,
    codec::{self, Group},
    wire::{self, Call},
};
use crate::proof;
use rustix::{
    fs::{CWD, Mode, OFlags, ResolveFlags, openat2},
    net::{
        AddressFamily, SocketAddrUnix, SocketFlags, SocketType, connect, socket_with,
        sockopt::socket_peercred,
    },
};
use std::{
    fs::File,
    io::{self, Read, Write},
    os::{
        fd::AsRawFd,
        unix::{
            fs::{FileTypeExt, MetadataExt},
            net::UnixStream,
        },
    },
    path::Path,
    sync::atomic::{AtomicU32, Ordering},
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

const SOCKET: &str = "/run/cups/cups.sock";
const HEADER: usize = 8 * 1024;
const BODY: usize = 128 * 1024;
const TIMEOUT: Duration = Duration::from_millis(750);
static NEXT: AtomicU32 = AtomicU32::new(0);

pub(super) struct Client {
    uid: u32,
    user: String,
    server: Option<String>,
    #[cfg(test)]
    fixture: Option<std::path::PathBuf>,
}

impl Client {
    pub(super) fn user() -> Result<Self> {
        Self::new(false)
    }
    pub(super) fn admin() -> Result<Self> {
        Self::new(true)
    }

    fn new(admin: bool) -> Result<Self> {
        let uid = niridesk_fs::effective_uid();
        let user = niridesk_fs::current_username_trusted().map_err(|_| Issue::Account)?;
        if niridesk_fs::real_uid() != uid
            || (uid == 0) != admin
            || !wire::valid_user(&user)
            || (!admin
                && ["root", "anonymous", "nobody"]
                    .iter()
                    .any(|s| user.eq_ignore_ascii_case(s)))
        {
            return Err(Issue::Account);
        }
        Ok(Self {
            uid,
            user,
            server: None,
            #[cfg(test)]
            fixture: None,
        })
    }

    #[cfg(test)]
    pub(super) fn fixture(path: &Path, user: &str, uid: u32) -> Self {
        Self {
            uid,
            user: user.into(),
            server: None,
            fixture: Some(path.to_path_buf()),
        }
    }

    pub(super) fn uid(&self) -> u32 {
        self.uid
    }
    pub(super) fn username(&self) -> &str {
        &self.user
    }
    pub(super) fn server(&self) -> Result<&str> {
        self.server.as_deref().ok_or(Issue::Unavailable)
    }

    fn endpoint(&self) -> (&Path, u32) {
        #[cfg(test)]
        if let Some(path) = self.fixture.as_deref() {
            return (path, niridesk_fs::effective_uid());
        }
        (Path::new(SOCKET), 0)
    }

    fn connect(&mut self) -> Result<(UnixStream, String)> {
        let (path, owner) = self.endpoint();
        let (node, identity) = open(path, owner)?;
        let address = SocketAddrUnix::new(format!("/proc/self/fd/{}", node.as_raw_fd()))
            .map_err(|_| Issue::Unsafe)?;
        let fd = socket_with(
            AddressFamily::UNIX,
            SocketType::STREAM,
            SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
            None,
        )
        .map_err(|_| Issue::Unavailable)?;
        connect(&fd, &address).map_err(|_| Issue::Unavailable)?;
        let peer = socket_peercred(&fd).map_err(|_| Issue::Unsafe)?;
        if peer.uid.as_raw() != owner || peer.pid.as_raw_pid() <= 0 {
            return Err(Issue::Unsafe);
        }
        let id = proof::content(
            "cups-server-v1",
            Some(&format!("{identity}:{}", peer.pid.as_raw_pid())),
        );
        if self.server.as_ref().is_some_and(|known| *known != id)
            || open(path, owner)?.1 != identity
        {
            return Err(Issue::Changed);
        }
        self.server = Some(id);
        let stream = UnixStream::from(fd);
        stream
            .set_nonblocking(false)
            .map_err(|_| Issue::Unavailable)?;
        Ok((stream, identity))
    }

    pub(super) fn call(&mut self, call: Call<'_>) -> Result<Vec<Group>> {
        let id = NEXT.fetch_add(1, Ordering::Relaxed) % (i32::MAX as u32) + 1;
        let body = wire::encode(call, id, &self.user)?;
        let (mut stream, identity) = self.connect()?;
        let result = exchange(&mut stream, call, id, &self.user, &body);
        let (path, owner) = self.endpoint();
        if !open(path, owner).is_ok_and(|(_, after)| after == identity) {
            return Err(if call.change() {
                Issue::Unverified
            } else {
                Issue::Changed
            });
        }
        match result {
            // At this point bytes may have reached the scheduler. A lost
            // response is never grounds for a retry, rollback or success.
            Err(Issue::Denied | Issue::NotFound | Issue::Unsupported | Issue::Changed) => result,
            Err(_) if call.change() => Err(Issue::Unverified),
            _ => result,
        }
    }
}

fn open(path: &Path, owner: u32) -> Result<(File, String)> {
    let open_node = |path: &Path| {
        openat2(
            CWD,
            path,
            OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS,
        )
        .map(File::from)
        .map_err(|error| match error {
            rustix::io::Errno::NOENT => Issue::Unavailable,
            rustix::io::Errno::ACCESS => Issue::Denied,
            _ => Issue::Unsafe,
        })
    };
    let dir = open_node(path.parent().ok_or(Issue::Unsafe)?)?;
    let parent = dir.metadata().map_err(|_| Issue::Unsafe)?;
    if !parent.is_dir() || parent.uid() != owner || parent.mode() & 0o022 != 0 {
        return Err(Issue::Unsafe);
    }
    let node = open_node(path)?;
    let meta = node.metadata().map_err(|_| Issue::Unsafe)?;
    // A socket may allow ordinary clients to connect. Root must own its
    // directory, the socket inode and the listening process independently.
    if !meta.file_type().is_socket() || meta.uid() != owner || meta.nlink() != 1 {
        return Err(Issue::Unsafe);
    }
    Ok((
        node,
        format!(
            "{}:{}:{}:{}:{}:{}",
            meta.dev(),
            meta.ino(),
            meta.mode(),
            meta.gid(),
            meta.ctime(),
            meta.ctime_nsec()
        ),
    ))
}

/// Linux can return EINTR even on a socket with a receive/send timeout.
/// Retry only the interrupted syscall on the same stream, recomputing the
/// remaining budget each time. An error from Read/Write means no bytes were
/// transferred by that call. Any positive count goes back to the caller,
/// including a short write: never restart an IPP request.
fn timed_io(
    deadline: Instant,
    mut operation: impl FnMut(Duration) -> io::Result<usize>,
) -> Result<usize> {
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(Issue::Timeout);
        }
        match operation(remaining) {
            Ok(n) => return Ok(n),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(Issue::Timeout),
        }
    }
}

fn exchange(
    stream: &mut UnixStream,
    call: Call<'_>,
    id: u32,
    user: &str,
    body: &[u8],
) -> Result<Vec<Group>> {
    let mut request=Zeroizing::new(format!(
        "POST {} HTTP/1.1\r\nHost: localhost:631\r\nContent-Type: application/ipp\r\nContent-Length: {}\r\nAuthorization: PeerCred {user}\r\nConnection: close\r\n\r\n",
        call.path(),body.len()
    ).into_bytes());
    request.extend_from_slice(body);
    let deadline = Instant::now() + TIMEOUT;
    let sent = timed_io(deadline, |left| {
        stream.set_write_timeout(Some(left))?;
        stream.write(&request)
    })?;
    if sent != request.len() {
        return Err(Issue::Invalid);
    }
    // The daemon can send unsolicited private fields. Reserve the
    // bounded frame once to avoid resizing and leaving earlier bytes
    // behind in a released allocation before Zeroizing runs.
    let mut response = Zeroizing::new(Vec::with_capacity(HEADER + BODY));
    let mut chunk = Zeroizing::new([0_u8; 4096]);
    let mut framing = None;
    loop {
        let n = timed_io(deadline, |left| {
            stream.set_read_timeout(Some(left))?;
            stream.read(chunk.as_mut_slice())
        })?;
        if n == 0 || response.len() + n > HEADER + BODY {
            return Err(Issue::Invalid);
        }
        response.extend_from_slice(&chunk[..n]);
        if framing.is_none() {
            framing = http(&response)?;
        }
        if let Some((start, len)) = framing {
            if response.len() > start + len {
                return Err(Issue::Invalid);
            }
            if response.len() == start + len {
                return codec::decode(&response[start..], id, call);
            }
        }
    }
}

pub(super) fn http(data: &[u8]) -> Result<Option<(usize, usize)>> {
    let Some(end) = data[..HEADER.min(data.len())]
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
    else {
        return if data.len() >= HEADER {
            Err(Issue::Invalid)
        } else {
            Ok(None)
        };
    };
    let headers = std::str::from_utf8(&data[..end]).map_err(|_| Issue::Invalid)?;
    let mut lines = headers.split("\r\n");
    let first = lines.next().ok_or(Issue::Invalid)?;
    if first.bytes().any(|c| c.is_ascii_control()) {
        return Err(Issue::Invalid);
    }
    let mut status = first.split_ascii_whitespace();
    if !matches!(status.next(), Some("HTTP/1.1" | "HTTP/1.0")) {
        return Err(Issue::Invalid);
    }
    match status.next() {
        Some("200") => {}
        Some("401" | "403") => return Err(Issue::Denied),
        _ => return Err(Issue::Invalid),
    }
    let mut length = None;
    let mut ipp = false;
    for line in lines {
        let (key, value) = line.split_once(':').ok_or(Issue::Invalid)?;
        if key.is_empty()
            || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            || value.bytes().any(|c| c.is_ascii_control() && c != b'\t')
        {
            return Err(Issue::Invalid);
        }
        let value = value.trim_matches([' ', '\t']);
        match key.to_ascii_lowercase().as_str() {
            "content-type" if !ipp && value.eq_ignore_ascii_case("application/ipp") => ipp = true,
            "content-length" if length.is_none() && value.bytes().all(|b| b.is_ascii_digit()) => {
                length = Some(value.parse::<usize>().map_err(|_| Issue::Invalid)?);
            }
            "content-type" | "content-length" | "transfer-encoding" | "content-encoding"
            | "location" => return Err(Issue::Invalid),
            _ => {}
        }
    }
    let len = length
        .filter(|v| ipp && (10..=BODY).contains(v))
        .ok_or(Issue::Invalid)?;
    Ok(Some((end + 4, len)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interruption_resumes_only_the_pending_call_on_the_original_budget() {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut attempts = 0;
        let mut previous = Duration::MAX;
        let result = timed_io(deadline, |remaining| {
            assert!(!remaining.is_zero() && remaining <= previous);
            previous = remaining;
            attempts += 1;
            match attempts {
                1 | 2 => Err(io::ErrorKind::Interrupted.into()),
                3 => Ok(1),
                _ => panic!("partial write must not replay"),
            }
        });
        assert_eq!(result, Ok(1));
        assert_eq!(attempts, 3);
    }

    #[test]
    fn never_retry_an_expired_call_eof_or_other_socket_errors() {
        let expired = timed_io(Instant::now(), |_| panic!("expired call"));
        assert_eq!(expired, Err(Issue::Timeout));
        for kind in [
            io::ErrorKind::BrokenPipe,
            io::ErrorKind::WouldBlock,
            io::ErrorKind::TimedOut,
        ] {
            let mut attempts = 0;
            let result = timed_io(Instant::now() + Duration::from_secs(10), |_| {
                attempts += 1;
                Err(kind.into())
            });
            assert_eq!(result, Err(Issue::Timeout));
            assert_eq!(attempts, 1);
        }
        let mut reads = 0;
        let eof = timed_io(Instant::now() + Duration::from_secs(10), |_| {
            reads += 1;
            Ok(0)
        });
        assert_eq!(eof, Ok(0));
        assert_eq!(reads, 1);
    }
}
