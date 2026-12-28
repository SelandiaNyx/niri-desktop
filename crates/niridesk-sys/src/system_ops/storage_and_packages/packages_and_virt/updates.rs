//! On-demand repository checks. Keep pacman-contrib's throwaway database in a
//! private, unique directory and never sync the host database. Distinguish an
//! empty successful check from an absent helper, a timeout and a truncated list.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::time::Duration;

use crate::app_store_and_netsec::validate_arch_package_name;
use crate::cmd_env::resolve_polkit_target;
use crate::polkit::{SANITIZED_PKEXEC_PATH, run_command_output_bounded_async};
use crate::system_ops::create_unique_stage_dir;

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
    let Ok(stage) = create_unique_stage_dir("checkupdates") else {
        return (Status::Failed, vec![]);
    };
    // Some versions of checkupdates expand CHECKUPDATES_DB unquoted on exit.
    // Anchor it in the private working directory using a constant absolute name
    // that contains no glob or shell separators, even for unusual XDG paths.
    let mut cmd = tokio::process::Command::new(helper);
    cmd.env_clear()
        .env("PATH", SANITIZED_PKEXEC_PATH)
        .env("LC_ALL", "C")
        .env("HOME", &stage.0)
        .env("TMPDIR", &stage.0)
        .env("CHECKUPDATES_DB", "/proc/self/cwd/db")
        .current_dir(&stage.0)
        .arg("--nocolor")
        .kill_on_drop(true);
    let result =
        run_command_output_bounded_async(cmd, Duration::from_secs(60), MAX_BYTES, "checkupdates")
            .await;
    if let Ok(out) = result
        && let Some(rows) = parse_check(out.status.code(), &out.stdout, &out.stderr)
    {
        return (Status::Checked, rows);
    }
    (Status::Failed, vec![])
}

#[cfg(test)]
mod tests {
    use super::*;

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
