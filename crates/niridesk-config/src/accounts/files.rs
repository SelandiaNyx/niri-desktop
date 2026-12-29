//! Trusted local reads. Only five public databases are opened here,
//! relative to pinned /etc. No caller-controlled roots, NSS lookups,
//! password files, directory writes, external utilities or PATH searches.

use super::{AccountError, LocalAccounts, catalog::usable_shell};
use crate::proof;
use niridesk_fs::transaction::{Directory, Snapshot};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

pub const GPASSWD: &str = "/usr/bin/gpasswd";
const MAX_DATABASE: usize = 4 * 1024 * 1024;
const MAX_POLICY: usize = 256 * 1024;

fn root_executable(path: &Path) -> bool {
    let Some(parent) = path.parent() else {
        return false;
    };
    if !parent.ancestors().all(|p| {
        fs::symlink_metadata(p)
            .is_ok_and(|m| m.is_dir() && m.uid() == 0 && m.mode() & 0o022 == 0 && m.mode() & 1 != 0)
    }) {
        return false;
    }
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    meta.is_file() && meta.uid() == 0 && meta.mode() & 0o022 == 0 && meta.mode() & 1 != 0
}

pub fn trusted_gpasswd() -> bool {
    // Distribution gpasswd may be setuid. The dedicated NiriDesk helper
    // is separately checked by the Polkit client before elevation.
    root_executable(Path::new(GPASSWD))
}

fn trusted_shell(raw: &str) -> bool {
    let path = Path::new(raw);
    if !matches!(
        path.parent().and_then(Path::to_str),
        Some("/bin" | "/sbin" | "/usr/bin" | "/usr/sbin" | "/usr/local/bin" | "/usr/local/sbin")
    ) {
        return false;
    }
    fs::canonicalize(path).is_ok_and(|resolved| {
        resolved.to_str().is_some_and(usable_shell) && root_executable(&resolved)
    })
}

fn read(dir: &Directory, name: &str, limit: usize) -> Result<Snapshot, AccountError> {
    dir.read(OsStr::new(name), limit)
        .ok()
        .flatten()
        .ok_or(AccountError::Unreadable)
}

pub(super) fn text(snapshot: &Snapshot) -> Result<&str, AccountError> {
    std::str::from_utf8(&snapshot.data).map_err(|_| AccountError::Unreadable)
}

pub(super) fn version(scope: &str, files: &[&Snapshot]) -> String {
    // Only inode metadata contributes to this race detector. Even a
    // legacy passwd/group file might contain a secret in its second field.
    let mut stamps = String::new();
    for file in files {
        let entry = &file.stamp;
        stamps.push_str(&format!(
            "{}:{}:{}:{}:{}:{}:{}:{}:{}\n",
            entry.dev,
            entry.ino,
            entry.mode,
            entry.uid,
            entry.gid,
            entry.mtime.0,
            entry.mtime.1,
            entry.ctime.0,
            entry.ctime.1
        ));
    }
    proof::content(scope, Some(&stamps))
}

/// Read each database once per decision. Both request families use the
/// same trusted descriptors, limits and parser, never an NSS fallback.
pub(super) struct LocalFiles {
    pub passwd: Snapshot,
    pub group: Snapshot,
    pub defs: Snapshot,
    pub shells: Snapshot,
    pub nss: Snapshot,
}

impl LocalFiles {
    pub fn read(dir: &Directory) -> Result<Self, AccountError> {
        Ok(Self {
            passwd: read(dir, "passwd", MAX_DATABASE)?,
            group: read(dir, "group", MAX_DATABASE)?,
            defs: read(dir, "login.defs", MAX_POLICY)?,
            shells: read(dir, "shells", MAX_POLICY)?,
            nss: read(dir, "nsswitch.conf", MAX_POLICY)?,
        })
    }

    pub fn accounts(&self) -> Result<LocalAccounts, AccountError> {
        let mut accounts = LocalAccounts::parse(
            text(&self.passwd)?,
            text(&self.group)?,
            text(&self.defs)?,
            text(&self.shells)?,
            text(&self.nss)?,
        )?;
        accounts.identity_version = version(
            "accounts-local-v1",
            &[&self.passwd, &self.defs, &self.shells, &self.nss],
        );
        accounts.group_version = version("accounts-group-v1", &[&self.group]);
        Ok(accounts)
    }
}

impl LocalAccounts {
    /// Blocking. Call from a worker or the authorized one-shot process.
    pub fn read() -> Result<Self, AccountError> {
        let dir = Directory::open(Path::new("/etc"), 0).map_err(|_| AccountError::Unreadable)?;
        Self::read_from(&dir, trusted_shell)
    }

    fn read_from(dir: &Directory, shell_ok: impl Fn(&str) -> bool) -> Result<Self, AccountError> {
        let mut accounts = LocalFiles::read(dir)?.accounts()?;
        let mut checked = BTreeMap::new();
        accounts.users.retain(|user| {
            *checked
                .entry(user.shell.clone())
                .or_insert_with(|| shell_ok(&user.shell))
        });
        Ok(accounts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_only_local_snapshots_and_rejects_symlinks_and_unsafe_modes() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let base =
            std::env::temp_dir().join(format!("nd-local-accounts-{}", proof::new_nonce().unwrap()));
        fs::create_dir(&base).unwrap();
        fs::set_permissions(&base, fs::Permissions::from_mode(0o700)).unwrap();
        let dir = Directory::open(&base, niridesk_fs::effective_uid()).unwrap();
        for (name, data) in [
            ("passwd", "test:x:1000:1000::/home/test:/bin/zsh\n"),
            ("group", "test:x:1000:\nwheel:x:998:\n"),
            ("shells", "/bin/zsh\n"),
            ("login.defs", "UID_MIN 1000\n"),
            ("nsswitch.conf", "passwd: files\ngroup: files\n"),
        ] {
            fs::write(base.join(name), data).unwrap();
        }
        let accounts = LocalAccounts::read_from(&dir, |s| s == "/bin/zsh").unwrap();
        assert_eq!(accounts.users().len(), 1);
        let request = accounts.prepare("test", "wheel", true).unwrap();
        let filtered = LocalAccounts::read_from(&dir, |_| false).unwrap();
        assert!(filtered.users().is_empty());
        fs::write(base.join("group.alt"), "test:x:1000:\nwheel:x:998:\n").unwrap();
        fs::rename(base.join("group.alt"), base.join("group")).unwrap();
        let replaced = LocalAccounts::read_from(&dir, |_| true).unwrap();
        assert_eq!(request.validate(&replaced), Err(AccountError::Changed));
        fs::set_permissions(base.join("group"), fs::Permissions::from_mode(0o666)).unwrap();
        assert!(LocalAccounts::read_from(&dir, |_| true).is_err());
        fs::remove_file(base.join("group")).unwrap();
        symlink(base.join("shells"), base.join("group")).unwrap();
        assert!(LocalAccounts::read_from(&dir, |_| true).is_err());
        fs::remove_dir_all(base).unwrap();
    }
}
