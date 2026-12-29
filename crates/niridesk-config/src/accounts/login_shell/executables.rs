//! Trust only native interactive shells in system binary directories.
//! Resolve Arch's /bin alias and simple shell links one hop at a time.
//! No PATH, shell execution, user-supplied root or canonicalize shortcut.

use crate::proof;
use rustix::fs::{
    Mode, OFlags, StatVfsMountFlags, fgetxattr_query, fstatvfs, getxattr_query, open,
};
use rustix::io::Errno;
use std::fs::{self, File, Metadata};
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

pub const CHSH: &str = "/usr/bin/chsh";

/// Membership in /etc/shells is necessary but insufficient. Installers
/// also register wrappers, restricted shells, nologin and non-interactive
/// commands there. Unknown shells remain displayable but read-only.
pub(super) fn permitted(raw: &str) -> bool {
    let Some((dir, name)) = raw.rsplit_once('/') else {
        return false;
    };
    matches!(dir, "/bin" | "/usr/bin" | "/usr/local/bin")
        && matches!(
            name,
            "sh" | "bash"
                | "dash"
                | "ash"
                | "zsh"
                | "fish"
                | "ksh"
                | "ksh93"
                | "mksh"
                | "oksh"
                | "yash"
                | "csh"
                | "tcsh"
                | "elvish"
                | "nu"
                | "nushell"
                | "pwsh"
                | "ion"
                | "rc"
                | "osh"
                | "ysh"
                | "xonsh"
        )
}

fn missing<T>(result: Result<T, Errno>) -> bool {
    matches!(result, Err(Errno::NODATA | Errno::OPNOTSUPP))
}

fn directory(path: &Path, uid: u32) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| {
        m.is_dir()
            && m.uid() == uid
            && m.mode() & 0o133 == 0o111
            && missing(getxattr_query(path, "system.posix_acl_access"))
    })
}

/// Never canonicalize across an arbitrary link. A link through a writable
/// directory could resolve to a safe executable during review only.
fn directory_for(root: &Path, dir: &str, uid: u32) -> Option<PathBuf> {
    if !directory(root, uid) {
        return None;
    }
    let dir = if dir == "/bin" {
        let bin = root.join("bin");
        if directory(&bin, uid) {
            return Some(bin);
        }
        let meta = fs::symlink_metadata(&bin).ok()?;
        if !meta.is_symlink()
            || meta.uid() != uid
            || !matches!(
                fs::read_link(&bin).ok()?.to_str(),
                Some("usr/bin" | "/usr/bin")
            )
        {
            return None;
        }
        "/usr/bin"
    } else {
        dir
    };
    let mut path = root.to_owned();
    for part in dir.strip_prefix('/')?.split('/') {
        path.push(part);
        if !directory(&path, uid) {
            return None;
        }
    }
    Some(path)
}

fn stamp(meta: &Metadata) -> String {
    format!(
        "{}:{}:{}:{}:{}:{}:{}:{}:{}:{}",
        meta.dev(),
        meta.ino(),
        meta.uid(),
        meta.gid(),
        meta.mode(),
        meta.len(),
        meta.mtime(),
        meta.mtime_nsec(),
        meta.ctime(),
        meta.ctime_nsec()
    )
}

fn native_file(path: &Path, before: &Metadata, uid: u32, chsh: bool) -> Option<String> {
    // Distribution chsh may be setuid. No login shell receives that
    // exception. Refuse inherited capabilities, ACL exceptions, noexec
    // mounts, hard-linked aliases and script wrappers for both roles.
    if !before.is_file()
        || before.uid() != uid
        || before.nlink() != 1
        || before.mode() & 0o022 != 0
        || before.mode() & 0o555 != 0o555
        || before.mode() & (if chsh { 0o3000 } else { 0o7000 }) != 0
    {
        return None;
    }
    let fd = open(
        path,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        Mode::empty(),
    )
    .ok()?;
    let mut file = File::from(fd);
    let revision = stamp(before);
    if stamp(&file.metadata().ok()?) != revision
        || !missing(fgetxattr_query(&file, "security.capability"))
        || !missing(fgetxattr_query(&file, "system.posix_acl_access"))
        || fstatvfs(&file)
            .ok()?
            .f_flag
            .contains(StatVfsMountFlags::NOEXEC)
    {
        return None;
    }
    let mut elf = [0_u8; 64];
    file.read_exact(&mut elf).ok()?;
    // This is a file-format sanity check, never execution of the target.
    // The trusted directory chain and explicit names provide provenance.
    let phoff = u64::from_le_bytes(elf[32..40].try_into().ok()?);
    let count = u16::from_le_bytes([elf[56], elf[57]]);
    if &elf[..7] != b"\x7fELF\x02\x01\x01"
        || !matches!(elf[16..18], [2 | 3, 0])
        || elf[18..24] != [62, 0, 1, 0, 0, 0]
        || elf[24..32] == [0; 8]
        || elf[52..56] != [64, 0, 56, 0]
        || phoff < 64
        || count == 0
        || phoff.checked_add(u64::from(count) * 56)? > before.len()
        || stamp(&file.metadata().ok()?) != revision
    {
        return None;
    }
    Some(revision)
}

fn inspect(root: &Path, uid: u32, raw: &str, chsh: bool) -> Option<String> {
    let mut current = raw.to_owned();
    let mut chain = String::new();
    for _ in 0..6 {
        let allowed = if chsh {
            current == CHSH
        } else {
            permitted(&current)
        };
        if !allowed {
            return None;
        }
        let (dir, name) = current.rsplit_once('/')?;
        let path = directory_for(root, dir, uid)?.join(name);
        let entry = fs::symlink_metadata(&path).ok()?;
        if entry.uid() != uid {
            return None;
        }
        chain.push_str(&current);
        chain.push('\n');
        if !entry.is_symlink() {
            chain.push_str(&native_file(&path, &entry, uid, chsh)?);
            return Some(proof::content("login-program-v1", Some(&chain)));
        }
        if chsh {
            return None;
        }
        chain.push_str(&stamp(&entry));
        chain.push('\n');
        let target = fs::read_link(path).ok()?;
        let target = target.to_str()?;
        current = if target.starts_with('/') {
            target.to_owned()
        } else {
            format!("{dir}/{target}")
        };
    }
    None
}

pub(super) fn shell_revision(raw: &str) -> Option<String> {
    inspect(Path::new("/"), 0, raw, false)
}

pub fn trusted_chsh() -> bool {
    inspect(Path::new("/"), 0, CHSH, true).is_some()
}

#[cfg(test)]
mod tests;
