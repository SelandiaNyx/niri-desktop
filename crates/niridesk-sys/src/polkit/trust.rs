//! Verify system-owned installed helpers and the authorization executable.
//! Reject writable or linked ancestors. The authorization program itself
//! is the only executable here allowed to carry the setuid permission.

use std::{fs, os::unix::fs::MetadataExt, path::Path};

// Never run a user-built checkout or PATH-resolved executable as root. Requiring
// unwritable ancestors prevents a symlink or parent swap by the requesting user.
// No setuid, setgid or writable helper is needed. pkexec supplies the privilege.
fn trusted_mode(uid: u32, mode: u32, file: bool) -> bool {
    uid == 0 && mode & 0o022 == 0 && (!file || (mode & 0o6000 == 0 && mode & 0o111 != 0))
}

pub(crate) fn trusted_executable(path: &Path) -> bool {
    if !check(path, false) {
        return false;
    }
    let Ok(file) = fs::File::open(path) else {
        return false;
    };
    let Ok(meta) = file.metadata() else {
        return false;
    };
    // Each privileged role owns its inode. A hard link can silently turn a
    // replaced binary into a stale, independently invokable entry point.
    meta.nlink() == 1
        && installed(meta.uid(), meta.gid(), meta.mode())
        && matches!(
            rustix::fs::fgetxattr_query(&file, "security.capability"),
            Err(rustix::io::Errno::NODATA | rustix::io::Errno::OPNOTSUPP)
        )
}

// Match the package manifest and deployment health check. Helpers must
// acquire all authority through pkexec, never from file capabilities.
fn installed(uid: u32, gid: u32, mode: u32) -> bool {
    uid == 0 && gid == 0 && mode & 0o7777 == 0o755
}

/// Both account operations share the installed helper and its lock on
/// the distribution group utility. Never fall back to an executable in
/// the desktop session's PATH, a build tree or a home directory.
pub(crate) fn trusted_accounts_helper() -> Option<&'static str> {
    [
        "/usr/local/bin/niridesk-accounts",
        "/usr/bin/niridesk-accounts",
    ]
    .into_iter()
    .find(|path| trusted_executable(Path::new(path)))
    .filter(|_| niridesk_config::accounts::trusted_gpasswd())
}

pub(super) fn check(path: &Path, polkit: bool) -> bool {
    path.is_absolute()
        && path.ancestors().enumerate().all(|(i, component)| {
            fs::symlink_metadata(component).is_ok_and(|m| {
                (if i == 0 { m.is_file() } else { m.is_dir() })
                    && trusted_mode(
                        m.uid(),
                        if polkit && i == 0 {
                            m.mode() & !0o4000
                        } else {
                            m.mode()
                        },
                        i == 0,
                    )
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn requires_system_owned_non_writable_executable_and_ancestors() {
        assert!(trusted_mode(0, 0o755, true));
        assert!(trusted_mode(0, 0o755, false));
        for mode in [0o666, 0o644, 0o775, 0o757, 0o4755, 0o2755] {
            assert!(!trusted_mode(0, mode, true));
        }
        assert!(!trusted_mode(1000, 0o755, true));
        assert!(!trusted_mode(0, 0o777, false));
        assert!(!trusted_executable(Path::new("niridesk-scheduler")));
        assert!(installed(0, 0, 0o100755));
        for (uid, gid, mode) in [
            (1, 0, 0o755),
            (0, 27, 0o755),
            (0, 0, 0o700),
            (0, 0, 0o2755),
            (0, 0, 0o4755),
        ] {
            assert!(!installed(uid, gid, mode));
        }
    }
}
