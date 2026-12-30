//! Local package inventory and manually requested update checks. No mutation,
//! terminal launch or user-facing installation policy belongs to this scanner.
//! Run each query independently with a minimal environment, byte cap and deadline.

use std::collections::HashSet;
use std::path::Path;
use std::time::Duration;

use crate::cmd_env::{SessionEnvScope, sanitized_tokio_command};
use crate::polkit::run_command_output_bounded_async;
use crate::system_ops::command_in_path;

use super::super::systemd_journal::sanitize_single_line_text;
use super::optional_tools::detect_optional_tools;
use super::pacman_db::{ArchPackageReport, scan_installed_pacman_packages};

/// Maximum stdout/stderr bytes captured per package list query (`pacman -Q*`, `checkupdates`).
const MAX_PACKAGE_LIST_OUTPUT_BYTES: usize = 4 * 1024 * 1024;
const MAX_PACKAGE_NAME_BYTES: usize = 128;
const MAX_PACKAGE_LIST_LINES: usize = 20_000;

/// Package cache archives live directly in the configured directory. Keep
/// this approximate, read-only count independent of home trash operations.
/// Use descriptor-relative metadata, never recurse or open package data.
fn package_bytes(path: &Path) -> u64 {
    use rustix::fs::{AtFlags, CWD, Dir, FileType, Mode, OFlags, ResolveFlags, openat2, statat};
    let Ok(dir) = openat2(
        CWD,
        path,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    ) else {
        return 0;
    };
    let Ok(entries) = Dir::read_from(&dir) else {
        return 0;
    };
    entries
        .take(100_000)
        .flatten()
        .filter_map(|item| {
            let stat = statat(
                &dir,
                item.file_name(),
                AtFlags::SYMLINK_NOFOLLOW | AtFlags::NO_AUTOMOUNT,
            )
            .ok()?;
            (FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile)
                .then_some(stat.st_size.max(0) as u64)
        })
        .fold(0, u64::saturating_add)
}

/// Read-only Arch Linux package inventory (`/var/lib/pacman/local/*/desc`, `pacman -Qmq`, `pacman -Qtdq`,
/// `checkupdates`) executed concurrently with bounded timeouts and output caps.
pub async fn probe_arch_packages(run_checkupdates: bool) -> ArchPackageReport {
    let orphan_fut = async {
        let Ok(mut cmd) = sanitized_tokio_command("pacman", SessionEnvScope::Minimal) else {
            return Vec::new();
        };
        cmd.arg("-Qtdq");
        // Timeout, I/O error, and non-zero exit (e.g. no orphans) all degrade to an empty list.
        match run_command_output_bounded_async(
            cmd,
            Duration::from_secs(4),
            MAX_PACKAGE_LIST_OUTPUT_BYTES,
            "pacman -Qtdq",
        )
        .await
        {
            Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout)
                .lines()
                .take(MAX_PACKAGE_LIST_LINES)
                .map(|s| sanitize_single_line_text(s.trim(), MAX_PACKAGE_NAME_BYTES))
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>(),
            _ => Vec::new(),
        }
    };

    let foreign_fut = async {
        let Ok(mut cmd) = sanitized_tokio_command("pacman", SessionEnvScope::Minimal) else {
            return HashSet::new();
        };
        cmd.arg("-Qmq");
        // Timeout, I/O error, and non-zero exit degrade to an empty set.
        match run_command_output_bounded_async(
            cmd,
            Duration::from_secs(4),
            MAX_PACKAGE_LIST_OUTPUT_BYTES,
            "pacman -Qmq",
        )
        .await
        {
            Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout)
                .lines()
                .take(MAX_PACKAGE_LIST_LINES)
                .map(|s| sanitize_single_line_text(s.trim(), MAX_PACKAGE_NAME_BYTES))
                .filter(|s| !s.is_empty())
                .collect::<HashSet<_>>(),
            _ => HashSet::new(),
        }
    };

    let updates_fut = super::updates::check_updates(run_checkupdates);
    let (orphan_packages, foreign_set, (update_status, pending_repo_updates)) =
        tokio::join!(orphan_fut, foreign_fut, updates_fut);

    let orphan_set: HashSet<String> = orphan_packages.iter().cloned().collect();
    let local_res = tokio::task::spawn_blocking(move || {
        let installed_packages = scan_installed_pacman_packages(
            Path::new("/var/lib/pacman/local"),
            &foreign_set,
            &orphan_set,
        );
        let installed_count = installed_packages.len();
        let pacman_cache_bytes = package_bytes(Path::new("/var/cache/pacman/pkg"));
        let aur_helper = if command_in_path("paru") {
            Some("paru".to_string())
        } else if command_in_path("yay") {
            Some("yay".to_string())
        } else {
            None
        };
        let optional_tools = detect_optional_tools();
        (
            installed_count,
            pacman_cache_bytes,
            aur_helper,
            optional_tools,
            installed_packages,
        )
    })
    .await;

    let (installed_count, pacman_cache_bytes, aur_helper, optional_tools, installed_packages) =
        local_res.unwrap_or_default();

    ArchPackageReport {
        installed_count,
        orphan_packages,
        pacman_cache_bytes,
        update_status,
        pending_repo_updates,
        aur_helper,
        optional_tools,
        installed_packages,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_usage_excludes_links_and_nested_user_material() {
        let stage = crate::system_ops::create_unique_stage_dir("pkg-usage").unwrap();
        let root = &stage.0;
        std::fs::write(root.join("package.pkg.tar.zst"), "only").unwrap();
        std::fs::create_dir(root.join("nested")).unwrap();
        std::fs::write(root.join("nested/other"), "ignore").unwrap();
        std::os::unix::fs::symlink(root.join("nested/other"), root.join("alias")).unwrap();
        std::os::unix::fs::symlink(root.join("nested"), root.join("linked")).unwrap();
        assert_eq!(package_bytes(root), 4);
        assert_eq!(package_bytes(&root.join("linked")), 0);
    }
}
