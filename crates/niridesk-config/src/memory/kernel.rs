//! Read and compare the five exact procfs/sysfs attributes. Opening their
//! mount root separately allows /proc and /sys to be mounts but rejects a
//! bind mount or symbolic link below either one. Never create, truncate,
//! chmod or sync virtual files. A sysctl update must be a single write.

use std::fs::File;
use std::io::{self, ErrorKind, Read, Write};

use super::{
    Field, Group,
    field::decimal,
    live::{Image, LIMIT, Reading},
};
use rustix::fs::{
    CWD, FileType, Mode, OFlags, PROC_SUPER_MAGIC, ResolveFlags, StatVfsMountFlags, fstat, fstatfs,
    openat2,
};

// linux/magic.h. rustix defines PROC_SUPER_MAGIC but not SYSFS_MAGIC.
const SYSFS_MAGIC: u64 = 0x6265_6572;
const DENOM: &str = "/proc/sys/vm/vfs_cache_pressure_denom";
fn denied() -> io::Error {
    ErrorKind::PermissionDenied.into()
}

struct Node {
    file: File,
    id: (u64, u64),
    writable: bool,
}

fn open(path: &'static str, writing: bool) -> io::Result<Node> {
    let (base, leaf, magic) = if let Some(leaf) = path.strip_prefix("/proc/") {
        ("/proc", leaf, PROC_SUPER_MAGIC as u64)
    } else {
        (
            "/sys",
            path.strip_prefix("/sys/").ok_or_else(denied)?,
            SYSFS_MAGIC,
        )
    };
    let root = openat2(
        CWD,
        base,
        OFlags::CLOEXEC | OFlags::PATH | OFlags::DIRECTORY,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )?;
    if fstatfs(&root)?.f_type as u64 != magic {
        return Err(denied());
    }
    let access = if writing {
        OFlags::WRONLY
    } else {
        OFlags::RDONLY
    };
    let fd = openat2(
        &root,
        leaf,
        access | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_XDEV | ResolveFlags::NO_SYMLINKS,
    )?;
    let meta = fstat(&fd)?;
    let fs = fstatfs(&fd)?;
    if fs.f_type as u64 != magic
        || FileType::from_raw_mode(meta.st_mode) != FileType::RegularFile
        || meta.st_nlink != 1
        || meta.st_uid != 0
        || meta.st_gid != 0
        || !matches!(meta.st_mode & 0o7777, 0o644 | 0o444)
    {
        return Err(denied());
    }
    let writable =
        meta.st_mode & 0o200 != 0 && fs.f_flags as u64 & StatVfsMountFlags::RDONLY.bits() == 0;
    if writing && !writable {
        return Err(denied());
    }
    Ok(Node {
        file: fd.into(),
        id: (meta.st_dev, meta.st_ino),
        writable,
    })
}

fn read(file: File) -> io::Result<String> {
    let mut body = String::new();
    file.take(LIMIT as u64 + 1).read_to_string(&mut body)?;
    if body.len() > LIMIT {
        return Err(ErrorKind::FileTooLarge.into());
    }
    Ok(body)
}

fn denominator() -> io::Result<Option<u32>> {
    match open(DENOM, false) {
        Ok(node) => {
            let raw = read(node.file)?;
            decimal(raw.strip_suffix('\n').unwrap_or(&raw))
                .filter(|n| *n != 0)
                .map(Some)
                .ok_or_else(denied)
        }
        // Older kernels have no tunable denominator. Lack of permission
        // or invalid data must not masquerade as the legacy fixed ratio.
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

pub fn observe(field: Field) -> io::Result<Reading> {
    let node = open(field.node(), false)?;
    let scale = if field == Field::CachePressure {
        denominator()?
    } else {
        None
    };
    Reading::parse(field, node.id, &read(node.file)?, scale)
}

pub fn can_write(reading: &Reading) -> bool {
    open(reading.field().node(), false)
        .is_ok_and(|node| node.writable && node.id == reading.identity())
        && reading.reversible()
}

pub fn snapshot(group: Group) -> Image {
    Image::capture(group, observe)
}

/// Used only by niridesk-admin. The kernel supplies no multi-node CAS.
/// Recheck after opening the write descriptor to narrow the gap, and let
/// the transaction verify the full image and conditionally compensate.
pub fn change(before: &Reading, after: &Reading) -> io::Result<()> {
    if before == after || before.replacing(after.value())? != *after {
        return Err(denied());
    }
    let mut node = open(before.field().node(), true)?;
    if node.id != before.identity() || observe(before.field())? != *before {
        return Err(ErrorKind::AlreadyExists.into());
    }
    let value = format!("{}\n", after.value());
    if node.file.write(value.as_bytes())? != value.len() {
        return Err(ErrorKind::WriteZero.into());
    }
    Ok(())
}
