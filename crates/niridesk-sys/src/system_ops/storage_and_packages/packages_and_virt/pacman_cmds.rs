//! Safe Arch Linux terminal install/uninstall argv builders and async package probe orchestrator.
//!
//! - **What this file owns**: `validate_arch_package_list`, `build_terminal_install_command`,
//!   `build_terminal_uninstall_command`, and `probe_arch_packages`.
//! - **Explicitly does NOT do**: Never executes installs or removals directly; only builds argv
//!   for an interactive user terminal.
//! - **Safety boundaries**: Strictly rejects flag-injection package names and inserts `--` before
//!   package arguments. Generates `-S --needed --` (never `-Sy <pkg>` partial upgrades) and
//!   `-Rn --` (never blind `-Rns` cascade removals). All read-only subprocesses run via
//!   `crate::cmd_env::sanitized_tokio_command` (`Minimal`: cleared env, `LC_ALL=C`, null stdin,
//!   `kill_on_drop(true)`) and `run_command_output_bounded_async` (bounded timeouts and output caps).

use std::collections::HashSet;
use std::path::Path;
use std::time::Duration;

use crate::cmd_env::{SessionEnvScope, sanitized_tokio_command};
use crate::polkit::run_command_output_bounded_async;
use crate::system_ops::{SystemOpsError, command_in_path, resolve_installed_terminal_exec_argv};

use super::super::systemd_journal::sanitize_single_line_text;
use super::super::user_caches::measure_dir_non_symlink;
use super::optional_tools::detect_optional_tools;
use super::pacman_db::{ArchPackageReport, scan_installed_pacman_packages};

/// Maximum stdout/stderr bytes captured per package list query (`pacman -Q*`, `checkupdates`).
const MAX_PACKAGE_LIST_OUTPUT_BYTES: usize = 4 * 1024 * 1024;
const MAX_PACKAGE_ARGS: usize = 256;
const MAX_PACKAGE_NAME_BYTES: usize = 128;
const MAX_PACKAGE_LIST_LINES: usize = 20_000;

/// Validate, trim, and deduplicate Arch package identifiers while blocking option injection.
pub(super) fn validate_arch_package_list(packages: &[&str]) -> Result<Vec<String>, SystemOpsError> {
    if packages.len() > MAX_PACKAGE_ARGS {
        return Err(SystemOpsError::Validation(
            "too many packages specified in a single command".into(),
        ));
    }
    let mut clean_pkgs = Vec::new();
    for pkg in packages {
        let p = pkg.trim();
        if p.is_empty()
            || p.len() > MAX_PACKAGE_NAME_BYTES
            || p.starts_with('-')
            || !p
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+' | '.'))
        {
            return Err(SystemOpsError::Validation(format!(
                "invalid Arch package identifier: {}",
                sanitize_single_line_text(p, 64)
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

    let updates_fut = async {
        if !run_checkupdates {
            return Vec::new();
        }
        let Ok(cmd) = sanitized_tokio_command("checkupdates", SessionEnvScope::Minimal) else {
            return Vec::new();
        };
        // Timeout, I/O error, and non-zero exit (e.g. exit 2 = up to date) degrade to empty.
        match run_command_output_bounded_async(
            cmd,
            Duration::from_secs(10),
            MAX_PACKAGE_LIST_OUTPUT_BYTES,
            "checkupdates",
        )
        .await
        {
            Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout)
                .lines()
                .take(MAX_PACKAGE_LIST_LINES)
                .map(|s| sanitize_single_line_text(s.trim(), 256))
                .filter(|s| !s.is_empty())
                .collect(),
            _ => Vec::new(),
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
