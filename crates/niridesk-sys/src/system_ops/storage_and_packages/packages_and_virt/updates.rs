//! On-demand repository checks. Keep pacman-contrib's throwaway database in a
//! private, unique directory and never sync the host database. Distinguish an
//! empty successful check from an absent helper, a timeout and a truncated list.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::{ffi::OsStr, io, os::fd::AsRawFd, time::Duration};

use crate::app_store_and_netsec::validate_arch_package_name;
use crate::cmd_env::resolve_polkit_target;
use crate::fs_safe::{effective_uid, transaction::Directory};
use crate::polkit::{SANITIZED_PKEXEC_PATH, local_group};
use crate::system_ops::{TempStageDir, create_unique_stage_dir};

const MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_UPDATES: usize = 20_000;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RepositoryUpdateStatus {
    #[default]
    Unchecked,
    Checked,
    ToolMissing,
    FakerootMissing,
    Failed,
}

fn parse_check(code: Option<i32>, stdout: &[u8], stderr: &[u8]) -> Option<Vec<String>> {
    // Exit 2 specifically means no updates, whereas exit 1 means failure.
    // A warning about a missing repository also prevents a complete report.
    if !stderr.is_empty() || stdout.len() >= MAX_BYTES {
        return None;
    }
    if code == Some(2) && stdout.is_empty() {
        return Some(Vec::new());
    }
    if code != Some(0) || !stdout.ends_with(b"\n") {
        return None;
    }
    let mut seen = HashSet::new();
    let mut updates = Vec::new();
    for line in std::str::from_utf8(stdout).ok()?.split_terminator('\n') {
        if updates.len() >= MAX_UPDATES || line.len() > 512 || !line.is_ascii() {
            return None;
        }
        let mut fields = line.split(' ');
        let name = fields.next()?;
        let old = fields.next()?;
        let arrow = fields.next()?;
        let new = fields.next()?;
        if fields.next().is_some()
            || validate_arch_package_name(name).is_err()
            || !seen.insert(name)
            || arrow != "->"
            || [old, new]
                .into_iter()
                .any(|v| v.is_empty() || !v.bytes().all(|b| b.is_ascii_graphic()))
        {
            return None;
        }
        updates.push(line.to_owned());
    }
    Some(updates)
}

/// A changed path must not cause cleanup to remove someone else's directory.
struct Stage {
    path: TempStageDir,
    directory: Directory,
}

impl Stage {
    fn new() -> io::Result<Self> {
        let mut path = create_unique_stage_dir("checkupdates")?;
        let directory = Directory::open(&path.0, effective_uid()).inspect_err(|_| {
            // No verified object to clean up. An empty path cannot name a file.
            path.0.clear();
        })?;
        Ok(Self { path, directory })
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        if self.directory.verify().is_err() {
            self.path.0.clear();
        }
    }
}

fn prepare(helper: &OsStr, directory: &Directory) -> io::Result<tokio::process::Command> {
    directory.require_absent(OsStr::new("db"))?;
    let fd = directory.duplicate_private_for_child()?;
    // Some versions of checkupdates expand CHECKUPDATES_DB unquoted on exit.
    // GNU mkdir -p can change its own cwd while traversing /proc/self/cwd.
    // An inherited descriptor stays fixed through mkdir, fakeroot and pacman,
    // and never puts XDG whitespace/globs or a reusable parent PID in the path.
    let root = format!("/proc/self/fd/{}", fd.as_raw_fd());
    let mut cmd = tokio::process::Command::new(helper);
    cmd.env_clear()
        .env("PATH", SANITIZED_PKEXEC_PATH)
        .env("LC_ALL", "C")
        .env("HOME", &root)
        .env("TMPDIR", &root)
        .env("CHECKUPDATES_DB", format!("{root}/db"))
        .current_dir(&root)
        .kill_on_drop(true);
    // SAFETY: The child owns its copy of an already occupied descriptor,
    // reserved before Rust creates its exec-error pipe. Only async-signal-safe
    // fcntl runs here, without allocations, locks or parent-side flag changes.
    unsafe {
        cmd.pre_exec(move || {
            rustix::io::fcntl_setfd(&fd, rustix::io::FdFlags::empty()).map_err(io::Error::from)
        });
    }
    Ok(cmd)
}

pub(crate) async fn check_updates(requested: bool) -> (RepositoryUpdateStatus, Vec<String>) {
    use RepositoryUpdateStatus as Status;
    if !requested {
        return (Status::Unchecked, vec![]);
    }
    let Some(helper) = resolve_polkit_target("checkupdates") else {
        return (Status::ToolMissing, vec![]);
    };
    if resolve_polkit_target("fakeroot").is_none() {
        return (Status::FakerootMissing, vec![]);
    }
    let Ok(stage) = Stage::new() else {
        return (Status::Failed, vec![]);
    };
    let Ok(mut cmd) = prepare(helper.as_ref(), &stage.directory) else {
        return (Status::Failed, vec![]);
    };
    cmd.arg("--nocolor");
    if let Ok(out) = local_group::run(cmd, Duration::from_secs(60), MAX_BYTES).await
        && stage.directory.verify().is_ok()
        && let Some(rows) = parse_check(out.status.code(), &out.stdout, &out.stderr)
    {
        return (Status::Checked, rows);
    }
    (Status::Failed, vec![])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt, symlink};

    fn scratch(label: &str) -> TempStageDir {
        let path = std::env::temp_dir().join(format!(
            "nd-updates tests * [x] ' & % $ {}-{label}",
            std::process::id()
        ));
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        TempStageDir(path)
    }

    fn script(dir: &Directory, source: &str) -> tokio::process::Command {
        let mut cmd = prepare(OsStr::new("/usr/bin/bash"), dir).unwrap();
        cmd.args(["--noprofile", "--norc", "-ec", source]);
        cmd
    }

    #[tokio::test]
    async fn gnu_mkdir_and_a_nested_shell_keep_the_private_database_pinned() {
        let scratch = scratch("mkdir");
        let dir = Directory::open(&scratch.0, effective_uid()).unwrap();
        let cmd = script(
            &dir,
            r#"
            [[ "$CHECKUPDATES_DB" =~ ^/proc/self/fd/[0-9]+/db$ ]]
            /usr/bin/mkdir -p "$CHECKUPDATES_DB"
            /usr/bin/bash --noprofile --norc -ec 'cd /; printf test > "$CHECKUPDATES_DB/db.lck"'
            [[ -f db/db.lck ]]
            trap 'rm -f $CHECKUPDATES_DB/db.lck' EXIT
            printf 'fixture 1 -> 2\n'
        "#,
        );
        let out = local_group::run(cmd, Duration::from_secs(5), 1024)
            .await
            .unwrap();
        assert_eq!(
            parse_check(out.status.code(), &out.stdout, &out.stderr),
            Some(vec!["fixture 1 -> 2".to_owned()])
        );
        assert!(scratch.0.join("db").is_dir());
        assert!(!scratch.0.join("db/db.lck").exists());
    }

    #[test]
    fn checks_reject_shared_paths_symlinks_and_preexisting_databases() {
        let base = scratch("refuse");
        let dir = Directory::open(&base.0, effective_uid()).unwrap();
        let helper = OsStr::new("/usr/bin/bash");
        let link = base.0.join("alias");
        symlink(&base.0, &link).unwrap();
        assert!(Directory::open(&link, effective_uid()).is_err());
        fs::set_permissions(&base.0, fs::Permissions::from_mode(0o750)).unwrap();
        assert!(prepare(helper, &dir).is_err());
        fs::set_permissions(&base.0, fs::Permissions::from_mode(0o700)).unwrap();
        let db = base.0.join("db");
        symlink("absent", &db).unwrap();
        assert!(prepare(helper, &dir).is_err());
        fs::remove_file(&db).unwrap();
        fs::create_dir(&db).unwrap();
        assert!(prepare(helper, &dir).is_err());
    }

    #[tokio::test]
    async fn replacing_a_stage_cannot_redirect_the_child_or_erase_its_replacement() {
        let base = scratch("swap");
        let path = base.0.join("stage");
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        let stage = Stage {
            path: TempStageDir(path.clone()),
            directory: Directory::open(&path, effective_uid()).unwrap(),
        };
        let cmd = script(&stage.directory, r#"mkdir -p "$CHECKUPDATES_DB""#);
        fs::rename(&path, base.0.join("old")).unwrap();
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        fs::write(path.join("owner"), "untouched").unwrap();
        let out = local_group::run(cmd, Duration::from_secs(5), 1024)
            .await
            .unwrap();
        assert!(out.status.success());
        assert!(stage.directory.verify().is_err());
        drop(stage);
        assert!(!path.join("db").exists());
        assert!(base.0.join("old/db").is_dir());
        assert_eq!(fs::read_to_string(path.join("owner")).unwrap(), "untouched");
    }

    #[tokio::test]
    async fn timeout_stops_the_grandchild_even_after_the_script_exits() {
        let base = scratch("timeout");
        let dir = Directory::open(&base.0, effective_uid()).unwrap();
        let cmd = script(
            &dir,
            r#"
            (printf pending > started; sleep 1.5; printf late > escaped) &
            exit 0
        "#,
        );
        let err = local_group::run(cmd, Duration::from_secs(1), 1024)
            .await
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(base.0.join("started").is_file());
        tokio::time::sleep(Duration::from_millis(750)).await;
        assert!(!base.0.join("escaped").exists());
    }

    #[tokio::test]
    async fn local_inventory_never_checks_for_updates() {
        assert_eq!(
            check_updates(false).await,
            (RepositoryUpdateStatus::Unchecked, vec![])
        );
    }

    #[test]
    fn empty_is_verified_only_with_explicit_no_updates_exit() {
        assert_eq!(parse_check(Some(2), b"", b""), Some(vec![]));
        for code in [None, Some(0), Some(1), Some(127)] {
            assert!(parse_check(code, b"", b"").is_none());
        }
        assert!(parse_check(Some(2), b"", b"missing repository").is_none());
        assert!(parse_check(Some(2), b"foo 1 -> 2\n", b"").is_none());
    }

    #[test]
    fn partial_lists_and_malformed_versions_are_not_successes() {
        let ok = "app 2:1.0-1 -> 2:1.0-2\nlib32-a 1 -> 2\n";
        assert_eq!(parse_check(Some(0), ok.as_bytes(), b"").unwrap().len(), 2);
        for bad in [
            "foo 1 -> 2",
            "foo 1 -> 2\nfoo 1 -> 2\n",
            "foo 1 -> 2\n\n",
            "foo 1 => 2\n",
            "foo 1 -> 2\x1b\n",
            "-a 1 -> 2\n",
            "app 1 -> \u{202e}2\n",
        ] {
            assert!(parse_check(Some(0), bad.as_bytes(), b"").is_none());
        }
        assert!(parse_check(Some(0), &vec![b'\n'; MAX_BYTES], b"").is_none());
    }
}
