//! Trusted systemd vendor-unit directories and packaged executable identity.
//! Only compiled-in paths are supplied by BlueZ and sched_ext policies.
//! Nothing here contacts a manager, runs a program or follows a symlink.

use niridesk_fs::transaction::Directory;
use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};
use std::fs::{File, Metadata};
use std::io::{self, ErrorKind, Read};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

pub(crate) const VENDOR_DIR: &str = "usr/lib/systemd/system";
fn denied() -> io::Error {
    ErrorKind::PermissionDenied.into()
}

pub(crate) fn checked_dir(root: &Path, rel: &str, uid: u32) -> io::Result<Directory> {
    let mut dir = Directory::open(root, uid)?;
    for part in Path::new(rel).iter() {
        dir = dir.child(part, false, false)?;
    }
    Ok(dir)
}

pub(crate) const SEARCH_DIRS: &[&str] = &[
    "etc/systemd/system.control",
    "run/systemd/system.control",
    "run/systemd/transient",
    "run/systemd/generator.early",
    "etc/systemd/system",
    "etc/systemd/system.attached",
    "run/systemd/system",
    "run/systemd/system.attached",
    "run/systemd/generator",
    "usr/local/lib/systemd/system",
    VENDOR_DIR,
    "run/systemd/generator.late",
];

pub(crate) fn checked_elf(root: &Path, uid: u32, gid: u32, command: &str) -> io::Result<Metadata> {
    let relative = Path::new(command.strip_prefix("/usr/").ok_or_else(denied)?);
    let subdir = relative
        .parent()
        .and_then(Path::to_str)
        .ok_or_else(denied)?;
    let program_dir = checked_dir(&root.join("usr"), subdir, uid)?;
    let usr_fd = openat2(
        CWD,
        root.join("usr"),
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )?;
    let open = |flags| {
        openat2(
            &usr_fd,
            relative,
            flags | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
        )
    };
    // Confirm a regular file before opening it for I/O. Even a fixed path
    // could be replaced with a device node or a FIFO on a broken machine.
    let meta = File::from(open(OFlags::PATH)?).metadata()?;
    if !meta.is_file()
        || meta.uid() != uid
        || meta.gid() != gid
        || meta.nlink() != 1
        || meta.mode() & 0o7777 != 0o755
    {
        return Err(denied());
    }
    let mut file = File::from(open(OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOCTTY)?);
    let actual = file.metadata()?;
    if (
        actual.dev(),
        actual.ino(),
        actual.ctime(),
        actual.ctime_nsec(),
    ) != (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec())
    {
        return Err(denied());
    }
    let mut elf = [0; 20];
    file.read_exact(&mut elf)?;
    if !elf.starts_with(b"\x7FELF\x02\x01\x01") || !matches!(elf[16..20], [2 | 3, 0, 62, 0]) {
        return Err(denied());
    }
    program_dir.verify()?;
    Ok(meta)
}
