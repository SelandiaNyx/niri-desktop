//! Safe Arch Linux terminal install/uninstall argv builders and async package probe orchestrator.
//!
//! - **What this file owns**: `validate_arch_package_list`, `build_terminal_install_command`,
//!   `build_terminal_uninstall_command`, and `probe_arch_packages`.
//! - **Explicitly does NOT do**: Never executes installs or removals directly; only builds argv
//!   for an interactive user terminal.
//! - **Safety boundaries**: Strictly rejects flag-injection package names and inserts `--` before
//!   package arguments. Generates `-S --needed --` (never `-Sy <pkg>` partial upgrades) and
//!   `-Rn --` (never blind `-Rns` cascade removals). All read-only subprocesses use `LC_ALL=C`,
//!   `Stdio::null()` stdin, `kill_on_drop(true)`, and bounded timeouts.

use std::collections::HashSet;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use tokio::process::Command;

use crate::system_ops::{SystemOpsError, command_in_path, resolve_installed_terminal_exec_argv};

use super::super::user_caches::measure_dir_non_symlink;
use super::optional_tools::detect_optional_tools;
use super::pacman_db::{ArchPackageReport, scan_installed_pacman_packages};

/// Validate, trim, and deduplicate Arch package identifiers while blocking option injection.
pub(super) fn validate_arch_package_list(packages: &[&str]) -> Result<Vec<String>, SystemOpsError> {
    let mut clean_pkgs = Vec::new();
    for pkg in packages {
        let p = pkg.trim();
        if p.is_empty()
            || p.starts_with('-')
            || !p
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+' | '.'))
        {
            return Err(SystemOpsError::Validation(format!(
                "invalid Arch package identifier: {p}"
            )));
        }
        if !clean_pkgs.contains(&p.to_string()) {
            clean_pkgs.push(p.to_string());
        }
    }
    if clean_pkgs.is_empty() {
        return Err(SystemOpsError::Validation(
            "at least one package must be specified".into(),
        ));
    }
    Ok(clean_pkgs)
}

/// Build an interactive user-terminal installation argv (`<term> [sudo pacman|paru|yay] -S --needed -- ...`).
/// Strictly uses `-S --needed` (never `-Sy <pkg>` partial upgrades) and separates operands with `--`.
pub fn build_terminal_install_command(
    packages: &[&str],
    use_aur_helper: bool,
) -> Result<Vec<String>, SystemOpsError> {
    let clean_pkgs = validate_arch_package_list(packages)?;
    let mut argv = resolve_installed_terminal_exec_argv()?;
    if use_aur_helper {
        let helper = if command_in_path("paru") {
            "paru"
        } else if command_in_path("yay") {
            "yay"
        } else {
            return Err(SystemOpsError::CommandFailed(
                "no AUR helper (paru or yay) is installed".into(),
            ));
        };
        argv.extend([
            helper.to_string(),
            "-S".to_string(),
            "--needed".to_string(),
            "--".to_string(),
        ]);
    } else {
        argv.extend([
            "sudo".to_string(),
            "pacman".to_string(),
            "-S".to_string(),
            "--needed".to_string(),
            "--".to_string(),
        ]);
    }
    argv.extend(clean_pkgs);
    Ok(argv)
}

/// Build an interactive user-terminal uninstallation argv (`<term> sudo pacman -Rn -- ...`).
/// Strictly uses `-Rn` (never blind `-Rns`) and always requires interactive user confirmation in terminal.
pub fn build_terminal_uninstall_command(packages: &[&str]) -> Result<Vec<String>, SystemOpsError> {
    let clean_pkgs = validate_arch_package_list(packages)?;
    let mut argv = resolve_installed_terminal_exec_argv()?;
    argv.extend([
        "sudo".to_string(),
        "pacman".to_string(),
        "-Rn".to_string(),
        "--".to_string(),
    ]);
    argv.extend(clean_pkgs);
    Ok(argv)
}

/// Read-only Arch Linux package inventory (`/var/lib/pacman/local/*/desc`, `pacman -Qmq`, `pacman -Qtdq`,
/// `checkupdates`) executed concurrently with bounded timeouts.
pub async fn probe_arch_packages(run_checkupdates: bool) -> ArchPackageReport {
    let orphan_fut = async {
        if command_in_path("pacman")
            && let Ok(Ok(out)) = tokio::time::timeout(
                Duration::from_secs(4),
                Command::new("pacman")
                    .arg("-Qtdq")
                    .env("LC_ALL", "C")
                    .stdin(Stdio::null())
                    .kill_on_drop(true)
                    .output(),
            )
            .await
            && out.status.success()
        {
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        }
    };

    let foreign_fut = async {
        if command_in_path("pacman")
            && let Ok(Ok(out)) = tokio::time::timeout(
                Duration::from_secs(4),
                Command::new("pacman")
                    .arg("-Qmq")
                    .env("LC_ALL", "C")
                    .stdin(Stdio::null())
                    .kill_on_drop(true)
                    .output(),
            )
            .await
            && out.status.success()
        {
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .collect::<HashSet<_>>()
        } else {
            HashSet::new()
        }
    };

    let updates_fut = async {
        if run_checkupdates
            && command_in_path("checkupdates")
            && let Ok(Ok(out)) = tokio::time::timeout(
                Duration::from_secs(10),
                Command::new("checkupdates")
                    .env("LC_ALL", "C")
                    .stdin(Stdio::null())
                    .kill_on_drop(true)
                    .output(),
            )
            .await
            && out.status.success()
        {
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .collect()
        } else {
            Vec::new()
        }
    };

    let (orphan_packages, foreign_set, pending_repo_updates) =
        tokio::join!(orphan_fut, foreign_fut, updates_fut);

    let orphan_set: HashSet<String> = orphan_packages.iter().cloned().collect();
    let local_res = tokio::task::spawn_blocking(move || {
        let installed_packages = scan_installed_pacman_packages(
            Path::new("/var/lib/pacman/local"),
            &foreign_set,
            &orphan_set,
        );
        let installed_count = installed_packages.len();
        let (pacman_cache_bytes, _) = measure_dir_non_symlink(Path::new("/var/cache/pacman/pkg"));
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
        pending_repo_updates,
        aur_helper,
        optional_tools,
        installed_packages,
    }
}
