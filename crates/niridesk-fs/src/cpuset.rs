//! Read-only cgroup2 check shared by container controllers. The kernel
//! exposes no capability flag for clearing a populated cpuset. Through
//! upstream 6.19 validate_change rejects nonempty → empty with ENOSPC even
//! on v2. Since 7.0 the restriction applies to v1 only. Never try writing
//! a test value, moving tasks or creating another group to find out.
//!
//! The release floor is conservative, not proof of downstream behavior.
//! A backport can leave this unavailable unnecessarily, a vendor reversal
//! can still reject an attempted reset. Writers must compare actual results.

use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, StatVfsMountFlags, fstatfs, openat2};
use std::{
    fs::File,
    io::{self, Read},
};

const CGROUP2_MAGIC: u64 = 0x6367_7270;
const PROC_MAGIC: u64 = 0x9fa0;
const READ: OFlags = OFlags::RDONLY
    .union(OFlags::CLOEXEC)
    .union(OFlags::NONBLOCK);
const DIRECT: ResolveFlags = ResolveFlags::BENEATH
    .union(ResolveFlags::NO_XDEV)
    .union(ResolveFlags::NO_SYMLINKS);

fn upstream_floor(release: &str) -> bool {
    if release.is_empty() || release.len() > 64 || release.bytes().any(|b| !b.is_ascii_graphic()) {
        return false;
    }
    let Some((major, tail)) = release.split_once('.') else {
        return false;
    };
    let Some((minor, tail)) = tail.split_once('.') else {
        return false;
    };
    let patch = tail.split(['-', '+', '.']).next().unwrap_or_default();
    let digits = |s: &str| s.parse::<u32>().ok().filter(|n| n.to_string() == s);
    let (Some(major), Some(_), Some(_)) = (digits(major), digits(minor), digits(patch)) else {
        return false;
    };
    major >= 7
        && !tail
            .split(['-', '+', '.'])
            .any(|part| part.starts_with("rc"))
}

fn exact_line(file: File) -> io::Result<String> {
    let mut line = String::new();
    file.take(257).read_to_string(&mut line)?;
    if line.len() > 256 || !line.ends_with('\n') {
        return Err(io::ErrorKind::InvalidData.into());
    }
    line.pop();
    Ok(line)
}

fn inspect(group: &File) -> io::Result<bool> {
    let mount = fstatfs(group)?;
    if mount.f_type as u64 != CGROUP2_MAGIC
        || !group.metadata()?.is_dir()
        || mount.f_flags as u64 & StatVfsMountFlags::RDONLY.bits() != 0
    {
        return Ok(false);
    }
    let field = |leaf: &str| -> io::Result<String> {
        let fd = openat2(group, leaf, READ, Mode::empty(), DIRECT)?;
        exact_line(fd.into())
    };
    if field("cgroup.type")? != "domain"
        || field("cpuset.cpus.partition")? != "member"
        || !field("cpuset.cpus.exclusive")?.is_empty()
        || !field("cpuset.cpus.exclusive.effective")?.is_empty()
    {
        return Ok(false);
    }
    let release = File::from(openat2(
        CWD,
        "/proc/sys/kernel/osrelease",
        READ,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )?);
    if fstatfs(&release)?.f_type as u64 != PROC_MAGIC {
        return Ok(false);
    }
    Ok(upstream_floor(&exact_line(release)?))
}

/// Call on the pinned leaf. This is an additional guard only. The caller
/// separately proves membership, ownership, effective CPUs and destination.
pub fn allows_populated_reset(group: &File) -> bool {
    matches!(inspect(group), Ok(true))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_distro_heuristic_or_malformed_release_can_opt_in() {
        for s in [
            "",
            "6.18.71-2-lts",
            "6.19.99_custom",
            "6.19.99-7.2.0",
            "7.0.0-rc4",
            "7.1",
            "7.x.1",
            "+7.1.0",
            "07.1.0",
            "7.1.0\n",
            "not-a-version",
        ] {
            assert!(!upstream_floor(s), "{s:?}");
        }
        for s in [
            "7.0.0",
            "7.3.11-arch1-2",
            "7.3.11-zen1-2-zen",
            "7.1.20-2-lts",
            "7.2.4-local",
        ] {
            assert!(upstream_floor(s), "{s}");
        }
    }
    #[test]
    fn ordinary_files_never_prove_an_inheritance_reset() {
        let temp = crate::sockets::SocketWorkspace::new().unwrap();
        let group = File::open(temp.path()).unwrap();
        assert!(!allows_populated_reset(&group));
    }
}
