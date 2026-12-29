//! Parse systemd's external-file identifier and corroborate it with the
//! inode's user.coredump.* attributes. Never read the core image itself,
//! a backtrace, command line, executable or journal from a reused PID.

use std::fs::{File, Metadata};
use std::io;
use std::os::unix::fs::MetadataExt;

use super::{Entry, denied};
use crate::proof;
use rustix::fs::fgetxattr;

#[derive(Debug)]
pub(super) struct Name<'a> {
    pub comm: &'a str,
    pub boot: &'a str,
    pub uid: u32,
    pub pid: u32,
    pub timestamp: u64,
}

/// Require canonical decimals. Parsing "+42" or "00042" as a PID can bind
/// two distinct filenames to the same user-facing record.
fn decimal<T: std::str::FromStr + ToString>(value: &str) -> Option<T> {
    let number = value.parse::<T>().ok()?;
    (number.to_string() == value).then_some(number)
}

pub(super) fn parse(name: &str) -> Option<Name<'_>> {
    let rest = name.strip_prefix("core.")?;
    let stem = [".zst", ".xz", ".lz4"]
        .iter()
        .find_map(|ext| rest.strip_suffix(ext))
        .unwrap_or(rest);
    let mut it = stem.rsplitn(5, '.');
    let timestamp = decimal::<u64>(it.next()?)?;
    let pid = decimal::<u32>(it.next()?)?;
    let boot = it.next()?;
    let uid = decimal::<u32>(it.next()?)?;
    let comm = it.next()?;
    if timestamp == 0
        || pid == 0
        || uid == u32::MAX
        || boot.len() != 32
        || !boot.bytes().all(|b| matches!(b,b'0'..=b'9'|b'a'..=b'f'))
        || boot.bytes().all(|b| b == b'0')
        || comm.is_empty()
        || comm.len() > 128
        || !comm.bytes().all(|b| b.is_ascii_graphic() && b != b'/')
    {
        return None;
    }
    Some(Name {
        comm,
        boot,
        uid,
        pid,
        timestamp,
    })
}

fn attribute(file: &File, name: &str) -> io::Result<String> {
    let mut bytes = [0u8; 128];
    let n = fgetxattr(file, name, &mut bytes[..])?;
    std::str::from_utf8(&bytes[..n])
        .map(str::to_owned)
        .map_err(|_| denied())
}

// The kernel's comm is untrusted. systemd uses xescape(comm, "./ ").
// Match the complete bytes; a cleaned-up display string never identifies a file.
fn escaped(comm: &str) -> String {
    use std::fmt::Write;
    let mut result = String::new();
    for b in comm.bytes() {
        if !(b'!'..=b'~').contains(&b) || matches!(b, b'.' | b'/' | b'\\') {
            let _ = write!(result, "\\x{b:02x}");
        } else {
            result.push(char::from(b));
        }
    }
    result
}

#[derive(Debug, Eq, PartialEq)]
pub(super) struct Stamp {
    dev: u64,
    ino: u64,
    len: u64,
    mode: u32,
    uid: u32,
    gid: u32,
    mtime: (i64, i64),
    pub ctime: (i64, i64),
}

pub(super) fn stamp(meta: &Metadata, owner: u32) -> io::Result<Stamp> {
    if !meta.is_file()
        || meta.uid() != owner
        || meta.nlink() != 1
        || meta.len() == 0
        || meta.mode() & 0o7777 & !0o640 != 0
        || meta.mode() & 0o400 == 0
    {
        return Err(denied());
    }
    Ok(Stamp {
        dev: meta.dev(),
        ino: meta.ino(),
        len: meta.len(),
        mode: meta.mode(),
        uid: meta.uid(),
        gid: meta.gid(),
        mtime: (meta.mtime(), meta.mtime_nsec()),
        ctime: (meta.ctime(), meta.ctime_nsec()),
    })
}

pub(super) fn identify(
    file: &File,
    filename: &str,
    parsed: &Name<'_>,
    parent: (u64, u64),
    owner: u32,
    before: &Stamp,
) -> io::Result<Entry> {
    let comm = attribute(file, "user.coredump.comm")?;
    let signal = decimal::<u8>(&attribute(file, "user.coredump.signal")?).ok_or_else(denied)?;
    if signal == 0 || signal > 64
        || attribute(file, "user.coredump.uid")? != parsed.uid.to_string()
        || attribute(file, "user.coredump.pid")? != parsed.pid.to_string()
        || attribute(file, "user.coredump.timestamp")? != parsed.timestamp.to_string()
        || escaped(&comm) != parsed.comm
        || comm.trim().is_empty()
        || comm.chars().any(|c| c.is_control() || matches!(c, '\u{061c}'|'\u{200b}'..='\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2060}'..='\u{206f}'|'\u{feff}'))
        || stamp(&file.metadata()?, owner)? != *before
    {
        return Err(denied());
    }
    // Include the full name (boot ID, compression scheme), parent and inode.
    // A token is a precondition, not authority. The root side independently
    // repeats ownership, requesting UID, metadata and attribute checks.
    let commitment = format!(
        "{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{signal}|{filename}",
        parent.0,
        parent.1,
        before.dev,
        before.ino,
        before.len,
        before.mode,
        before.uid,
        before.gid,
        before.mtime.0,
        before.mtime.1,
        before.ctime.0,
        before.ctime.1
    );
    let version = proof::content("external-core-v1", Some(&commitment));
    Ok(Entry {
        comm,
        boot: parsed.boot.to_owned(),
        pid: parsed.pid,
        uid: parsed.uid,
        signal,
        timestamp_us: parsed.timestamp,
        size_bytes: before.len,
        version,
        filename: filename.to_owned(),
    })
}
