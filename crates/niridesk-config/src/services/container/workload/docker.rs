//! A deliberately narrow local-only check for an already running Docker
//! service without systemd socket activation. Reject every nonempty or
//! unrecognized response. No Docker context, CLI, credentials, image pull,
//! remote address or container identifier is ever read or selected.

use super::{Reason, Result};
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
    io::{Read, Write},
    os::{
        fd::AsRawFd,
        unix::{
            fs::{FileTypeExt, MetadataExt},
            net::UnixStream,
        },
    },
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

const UNKNOWN: Reason = Reason::UnknownWorkload;
const REQUEST:&[u8]=b"GET /v1.44/containers/json?all=1&limit=1 HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";

fn open() -> Result<(File, String)> {
    let file = File::from(
        openat2(
            CWD,
            "/run/docker.sock",
            OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS,
        )
        .map_err(|_| UNKNOWN)?,
    );
    let meta = file.metadata().map_err(|_| UNKNOWN)?;
    if !meta.file_type().is_socket()
        || meta.uid() != 0
        || meta.nlink() != 1
        || meta.mode() & 0o002 != 0
    {
        return Err(Reason::Socket);
    }
    Ok((
        file,
        format!(
            "{}:{}:{}:{}:{}:{}",
            meta.dev(),
            meta.ino(),
            meta.gid(),
            meta.mode(),
            meta.ctime(),
            meta.ctime_nsec()
        ),
    ))
}

pub(super) fn idle(pid: u32) -> Result<String> {
    if pid <= 1 {
        return Err(UNKNOWN);
    }
    let (node, stamp) = open()?;
    // Connecting through the descriptor binds the same inode even if a
    // manager restarts between validation and connect. Never queue behind
    // a full backlog, redirect the request or contact a systemd listener.
    let addr =
        SocketAddrUnix::new(format!("/proc/self/fd/{}", node.as_raw_fd())).map_err(|_| UNKNOWN)?;
    let fd = socket_with(
        AddressFamily::UNIX,
        SocketType::STREAM,
        SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
        None,
    )
    .map_err(|_| UNKNOWN)?;
    connect(&fd, &addr).map_err(|_| UNKNOWN)?;
    let peer = socket_peercred(&fd).map_err(|_| UNKNOWN)?;
    if peer.uid.as_raw() != 0 || u32::try_from(peer.pid.as_raw_pid()).ok() != Some(pid) {
        return Err(UNKNOWN);
    }
    let mut stream = UnixStream::from(fd);
    stream.set_nonblocking(false).map_err(|_| UNKNOWN)?;
    exchange(&mut stream)?;
    if open()?.1 != stamp {
        return Err(Reason::Changed);
    }
    Ok(proof::content("docker-local", Some(&stamp)))
}

fn exchange(stream: &mut UnixStream) -> Result<()> {
    let deadline = Instant::now() + Duration::from_millis(750);
    stream
        .set_write_timeout(Some(Duration::from_millis(300)))
        .map_err(|_| UNKNOWN)?;
    if stream.write(REQUEST).map_err(|_| UNKNOWN)? != REQUEST.len() {
        return Err(UNKNOWN);
    }
    // Larger bodies might include names or labels. The only positive
    // answer is an exact empty array. Never log or deserialize a record.
    let mut bytes = Zeroizing::new([0_u8; 4096]);
    let mut size = 0;
    loop {
        let left = deadline
            .checked_duration_since(Instant::now())
            .ok_or(UNKNOWN)?;
        stream.set_read_timeout(Some(left)).map_err(|_| UNKNOWN)?;
        let n = stream.read(&mut bytes[size..]).map_err(|_| UNKNOWN)?;
        if n == 0 {
            return Err(UNKNOWN);
        }
        size += n;
        match empty_array(&bytes[..size])? {
            true => return Ok(()),
            false if size == bytes.len() => return Err(UNKNOWN),
            _ => {}
        }
    }
}

fn empty_array(data: &[u8]) -> Result<bool> {
    let Some(end) = data.windows(4).position(|s| s == b"\r\n\r\n") else {
        return Ok(false);
    };
    let text = std::str::from_utf8(&data[..end]).map_err(|_| UNKNOWN)?;
    let mut lines = text.split("\r\n");
    if lines.next() != Some("HTTP/1.1 200 OK") {
        return Err(UNKNOWN);
    }
    let mut length = None;
    let mut json = false;
    let mut docker = false;
    for line in lines {
        let (key, value) = line.split_once(": ").ok_or(UNKNOWN)?;
        match key.to_ascii_lowercase().as_str() {
            "content-type" if !json && value == "application/json" => json = true,
            "server" if !docker && value.starts_with("Docker/") => docker = true,
            "content-length" if length.is_none() => {
                length = Some(value.parse::<usize>().map_err(|_| UNKNOWN)?)
            }
            "content-length" | "content-type" | "server" | "transfer-encoding"
            | "content-encoding" => return Err(UNKNOWN),
            _ => {}
        }
    }
    let len = length.ok_or(UNKNOWN)?;
    if !docker || !json || len < 2 {
        return Err(UNKNOWN);
    }
    let body = &data[end + 4..];
    if len > 3 {
        return Err(Reason::Workload);
    }
    if body.len() < len {
        return Ok(false);
    }
    if body.len() == len && matches!(body, b"[]" | b"[]\n") {
        return Ok(true);
    }
    Err(UNKNOWN)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_complete_empty_plain_arrays_from_the_engine_allow_review() {
        let head = "HTTP/1.1 200 OK\r\nServer: Docker/28 (linux)\r\nContent-Type: application/json\r\nContent-Length: 3\r\n\r\n";
        let empty = format!("{head}[]\n");
        assert_eq!(empty_array(empty.as_bytes()), Ok(true));
        assert_eq!(empty_array(format!("{head}[").as_bytes()), Ok(false));
        assert_eq!(
            empty_array(head.replace("Length: 3", "Length: 230").as_bytes()),
            Err(Reason::Workload)
        );
        for bad in [
            empty.replace("200 OK", "403 Forbidden"),
            empty.replace("Docker/", "Podman/"),
            empty.replace("[]", "{}"),
            empty.replace("Length: 3", "Length: 3\r\nContent-Length: 3"),
            empty.replace("Length: 3", "Length: 3\r\nTransfer-Encoding: chunked"),
        ] {
            assert_eq!(empty_array(bad.as_bytes()), Err(UNKNOWN));
        }
    }
    #[test]
    fn private_socket_pair_gets_one_read_without_host_selection() {
        let (mut client, mut synthetic) = UnixStream::pair().unwrap();
        synthetic
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let peer = std::thread::spawn(move || {
            let mut message = [0; REQUEST.len()];
            synthetic.read_exact(&mut message).unwrap();
            assert_eq!(message, REQUEST);
            synthetic.write_all(b"HTTP/1.1 200 OK\r\nServer: Docker/28 (linux)\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n[]").unwrap();
        });
        assert!(exchange(&mut client).is_ok());
        peer.join().unwrap();
    }
}
