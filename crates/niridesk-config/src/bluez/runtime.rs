//! Verify the local system slice without enumerating unrelated processes.
//! A missing unit directory is meaningful only under verified cgroup v2.
//! The privileged writer additionally checks the binary and mount view;
//! an ordinary user generally cannot read another process's /proc/PID/exe.

use super::service::Vendor;
use niridesk_fs::transaction::Stamp;
use rustix::fs::{CWD, Mode, OFlags, PROC_SUPER_MAGIC, ResolveFlags, fstatfs, openat, openat2};
use std::fs::File;
use std::io::{self, ErrorKind, Read};
use std::os::unix::fs::MetadataExt;

const CGROUP2: u64 = 0x6367_7270;
const PATH_FLAGS: OFlags = OFlags::PATH.union(OFlags::CLOEXEC);
const DIRECT: ResolveFlags = ResolveFlags::BENEATH
    .union(ResolveFlags::NO_XDEV)
    .union(ResolveFlags::NO_SYMLINKS);
const MAX: u64 = 512;

fn denied() -> io::Error {
    ErrorKind::PermissionDenied.into()
}

fn kernel_dir(path: &str, magic: u64) -> io::Result<File> {
    let root = File::from(openat2(
        CWD,
        path,
        PATH_FLAGS | OFlags::DIRECTORY,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )?);
    if root.metadata()?.uid() != 0 || fstatfs(&root)?.f_type as u64 != magic {
        return Err(denied());
    }
    Ok(root)
}

fn read(root: &File, name: &str) -> io::Result<Vec<u8>> {
    let file = File::from(openat2(
        root,
        name,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
        DIRECT,
    )?);
    let meta = file.metadata()?;
    if !meta.is_file() || meta.uid() != 0 || meta.mode() & 0o022 != 0 {
        return Err(denied());
    }
    let mut bytes = Vec::new();
    file.take(MAX + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX {
        return Err(denied());
    }
    Ok(bytes)
}

fn single(bytes: &[u8]) -> io::Result<Option<u32>> {
    if bytes.is_empty() {
        return Ok(None);
    }
    let number = bytes.strip_suffix(b"\n").ok_or_else(denied)?;
    let pid = std::str::from_utf8(number)
        .ok()
        .and_then(|s| s.parse::<u32>().ok())
        .filter(|n| (2..=i32::MAX as u32).contains(n) && n.to_string().as_bytes() == number)
        .ok_or_else(denied)?;
    Ok(Some(pid))
}

fn member(slice: &File) -> io::Result<Option<u32>> {
    let unit = match openat2(
        slice,
        "bluetooth.service",
        PATH_FLAGS | OFlags::DIRECTORY,
        Mode::empty(),
        DIRECT,
    ) {
        Ok(dir) => File::from(dir),
        Err(rustix::io::Errno::NOENT) => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let meta = unit.metadata()?;
    if meta.uid() != 0 || meta.mode() & 0o022 != 0 {
        return Err(denied());
    }
    single(&read(&unit, "cgroup.procs")?)
}

fn command_ok(expected: &str, cmdline: &[u8], cgroup: &[u8]) -> bool {
    cmdline.strip_suffix(b"\0") == Some(expected.as_bytes())
        && cgroup == b"0::/system.slice/bluetooth.service\n"
}

fn identity(file: File) -> io::Result<(u64, u64)> {
    let meta = file.metadata()?;
    if !meta.is_file() || meta.uid() != 0 {
        return Err(denied());
    }
    Ok((meta.dev(), meta.ino()))
}

pub(super) fn observe(vendor: &Vendor, config: &Stamp) -> io::Result<Option<u32>> {
    let root = kernel_dir("/sys/fs/cgroup", CGROUP2)?;
    let slice = File::from(openat2(
        &root,
        "system.slice",
        PATH_FLAGS | OFlags::DIRECTORY,
        Mode::empty(),
        DIRECT,
    )?);
    let Some(pid) = member(&slice)? else {
        return Ok(None);
    };
    let procfs = kernel_dir("/proc", PROC_SUPER_MAGIC as u64)?;
    let proc = File::from(openat2(
        &procfs,
        pid.to_string(),
        PATH_FLAGS | OFlags::DIRECTORY,
        Mode::empty(),
        DIRECT,
    )?);
    if proc.metadata()?.uid() != 0
        || !command_ok(
            vendor.command,
            &read(&proc, "cmdline")?,
            &read(&proc, "cgroup")?,
        )
    {
        return Err(denied());
    }
    if rustix::process::geteuid().is_root() {
        // These two magic links are kernel attributes relative to the
        // already pinned PID, not arbitrary paths read from configuration.
        let exe = File::from(openat(&proc, "exe", PATH_FLAGS, Mode::empty())?);
        if identity(exe)? != vendor.executable {
            return Err(denied());
        }
        let ns = openat(&proc, "root", PATH_FLAGS | OFlags::DIRECTORY, Mode::empty())?;
        let view = openat2(
            &ns,
            "etc/bluetooth/main.conf",
            PATH_FLAGS,
            Mode::empty(),
            ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS,
        )?;
        if identity(view.into())? != (config.dev, config.ino) {
            return Err(denied());
        }
    }
    if member(&slice)? != Some(pid)
        || !command_ok(
            vendor.command,
            &read(&proc, "cmdline")?,
            &read(&proc, "cgroup")?,
        )
    {
        return Err(denied());
    }
    Ok(Some(pid))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exactly_one_daemon_without_overrides_or_extra_members() {
        assert_eq!(single(b"").unwrap(), None);
        assert_eq!(single(b"123\n").unwrap(), Some(123));
        for bad in [
            "0\n",
            "1\n",
            "02\n",
            "2\n3\n",
            "5",
            "+2\n",
            "4294967295\n",
            "a\n",
        ] {
            assert!(single(bad.as_bytes()).is_err());
        }
        let program = "/usr/lib/bluetooth/bluetoothd";
        let group = b"0::/system.slice/bluetooth.service\n";
        let ok = format!("{program}\0");
        assert!(command_ok(program, ok.as_bytes(), group));
        for args in ["-E", "--experimental", "-f", "--configfile", ""] {
            assert!(!command_ok(
                program,
                format!("{ok}{args}\0").as_bytes(),
                group
            ));
        }
        assert!(!command_ok(program, b"bluetoothd\0", group));
        assert!(!command_ok(
            program,
            ok.as_bytes(),
            b"0::/user.slice/bluetooth.service\n"
        ));
    }
}
