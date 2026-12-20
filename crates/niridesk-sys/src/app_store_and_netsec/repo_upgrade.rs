//! Live Arch Repository / AUR Search, Safe Polkit Package Install & Removal, and
//! Snapper-Backed Full System Upgrade (`niridesk-sys`).
//!
//! - **What this file owns**:
//!   - Read-only `pacman -Ss` / `paru -Ss` / `yay -Ss` search execution (`6s` timeout, `--color never`,
//!     strict flag-injection rejection) and multi-format output parsing (`parse_pacman_ss_output`).
//!   - Strict Arch package-name validation (`[a-z0-9@._+-]`) and 18-package core-OS uninstallation
//!     protection (`PROTECTED_CORE_PACKAGES`, `is_protected_core_package`).
//!   - Privileged package operations via Polkit (`install_official_packages_via_polkit`,
//!     `uninstall_packages_via_polkit`, `run_safe_system_upgrade_via_polkit`) with optional Snapper
//!     `root` pre-upgrade snapshot creation.
//! - **Explicitly does NOT touch**: Local `/var/lib/pacman/local` store probing (`catalog_store`),
//!   host firewall/ports (`firewall_ports`), user account/`greetd` (`account_greeter`), or `/etc/pacman.conf`.
//! - **Safety & fault-isolation boundaries**:
//!   - NEVER invokes Arch partial upgrades (`pacman -Sy <pkg>`): official installations always use
//!     `pacman -Syu --needed --noconfirm -- <pkgs...>`.
//!   - NEVER invokes blind cascade removal (`pacman -Rns`): removals always use `pacman -Rn --noconfirm --`
//!     after rejecting all [`PROTECTED_CORE_PACKAGES`].
//!   - Degrades gracefully from `paru`/`yay` to `pacman` if an AUR helper is missing or offline, and
//!     skips Snapper pre-snapshots cleanly when `snapper` or a `root` config is absent.

use std::fs;
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::system_ops::SystemOpsError;
use crate::systemd_ctrl::parse_snapper_configs_json;

use super::{
    POLKIT_SHORT_TIMEOUT, SHORT_PROBE_TIMEOUT, command_in_path, run_pkexec_captured,
    run_pkexec_strict, strip_ansi_escapes,
};

const SNAPPER_ROOT_CONFIG_PATH: &str = "/etc/snapper/configs/root";
const SEARCH_TIMEOUT: Duration = Duration::from_secs(6);
const POLKIT_PACKAGE_OP_TIMEOUT: Duration = Duration::from_secs(600);
const MAX_OUTPUT_TAIL_LINES: usize = 32;
const MAX_OUTPUT_TAIL_BYTES: usize = 4096;

/// Critical base, kernel, boot-chain, desktop, and privilege packages protected from accidental uninstallation.
pub const PROTECTED_CORE_PACKAGES: &[&str] = &[
    "base",
    "linux",
    "linux-lts",
    "linux-zen",
    "linux-cachyos",
    "linux-hardened",
    "linux-rt",
    "linux-rt-lts",
    "glibc",
    "systemd",
    "systemd-libs",
    "util-linux",
    "pacman",
    "bash",
    "coreutils",
    "filesystem",
    "openssl",
    "pam",
    "shadow",
    "dbus",
    "dbus-broker",
    "dbus-broker-units",
    "iproute2",
    "mkinitcpio",
    "dracut",
    "booster",
    "grub",
    "limine",
    "refind",
    "efibootmgr",
    "mesa",
    "wayland",
    "niri",
    "gtk4",
    "libadwaita",
    "polkit",
    "sudo",
    "networkmanager",
];

/// Result item returned by [`parse_pacman_ss_output`] and [`search_arch_packages`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoSearchResult {
    pub repo: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub installed: bool,
    pub is_aur: bool,
}

fn is_valid_repo_prefix(repo: &str) -> bool {
    !repo.is_empty()
        && repo
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'.' | b'_' | b'-'))
}

fn parse_pacman_ss_header_line(line: &str) -> Option<RepoSearchResult> {
    if line.is_empty() || line.starts_with(' ') || line.starts_with('\t') {
        return None;
    }
    let mut parts = line.split_whitespace();
    let repo_pkg = parts.next()?;
    let (repo, name) = repo_pkg.split_once('/')?;
    if !is_valid_repo_prefix(repo) || validate_arch_package_name(name).is_err() {
        return None;
    }

    let version = parts.next().unwrap_or("").to_string();
    let rest_lower = parts.collect::<Vec<_>>().join(" ").to_ascii_lowercase();
    let installed = rest_lower.contains("[installed]") || rest_lower.contains("[installed:");
    let is_aur = repo.eq_ignore_ascii_case("aur");

    Some(RepoSearchResult {
        repo: repo.to_string(),
        name: name.to_string(),
        version,
        description: String::new(),
        installed,
        is_aur,
    })
}

/// Parse standard 2-line `repo/name version [installed]\n    description` output produced by
/// `pacman -Ss`, `paru -Ss`, and `yay -Ss` (including size/vote brackets and `[Installed]` variants).
pub fn parse_pacman_ss_output(raw: &str) -> Vec<RepoSearchResult> {
    let cleaned = strip_ansi_escapes(raw);
    let mut results = Vec::new();
    let mut current: Option<RepoSearchResult> = None;

    for raw_line in cleaned.lines() {
        let line_no_cr = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line_no_cr.trim().is_empty() {
            if let Some(item) = current.take() {
                results.push(item);
            }
            continue;
        }
        if (line_no_cr.starts_with(' ') || line_no_cr.starts_with('\t'))
            && let Some(ref mut item) = current
        {
            let desc_piece = line_no_cr.trim();
            if !desc_piece.is_empty() {
                if !item.description.is_empty() {
                    item.description.push(' ');
                }
                item.description.push_str(desc_piece);
            }
            continue;
        }
        if let Some(header) = parse_pacman_ss_header_line(line_no_cr) {
            if let Some(prev) = current.take() {
                results.push(prev);
            }
            current = Some(header);
        } else if let Some(prev) = current.take() {
            results.push(prev);
        }
    }

    if let Some(last) = current.take() {
        results.push(last);
    }

    results
}

/// Validate a live package search query (non-empty, `<= 128` bytes, no leading `-` on any token,
/// and zero control characters).
pub fn validate_arch_search_query(query: &str) -> Result<Vec<String>, SystemOpsError> {
    let trimmed = query.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return Err(SystemOpsError::Validation(
            "package search query must be between 1 and 128 characters".into(),
        ));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(SystemOpsError::Validation(
            "package search query contains forbidden control characters".into(),
        ));
    }
    if trimmed.starts_with('-') {
        return Err(SystemOpsError::Validation(
            "package search query must not start with '-'".into(),
        ));
    }
    let terms: Vec<String> = trimmed
        .split_whitespace()
        .map(ToString::to_string)
        .collect();
    if terms.is_empty() || terms.iter().any(|t| t.starts_with('-')) {
        return Err(SystemOpsError::Validation(
            "package search terms must not start with '-'".into(),
        ));
    }
    Ok(terms)
}

async fn run_search_tool(
    bin: &str,
    terms: &[String],
) -> Result<(bool, i32, String, String), SystemOpsError> {
    let mut args = vec![
        "-Ss".to_string(),
        "--color".to_string(),
        "never".to_string(),
        "--".to_string(),
    ];
    args.extend(terms.iter().cloned());

    let mut cmd = Command::new(bin);
    cmd.args(&args)
        .env("LC_ALL", "C")
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .kill_on_drop(true);

    let out = tokio::time::timeout(SEARCH_TIMEOUT, cmd.output())
        .await
        .map_err(|_| {
            SystemOpsError::CommandFailed(format!("{bin} package search timed out after 6s"))
        })??;

    let code = out.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    Ok((out.status.success(), code, stdout, stderr))
}

/// Live Arch official repository & AUR package search (`6s` timeout).
///
/// Uses `paru -Ss` or `yay -Ss` when `include_aur` is true and an AUR helper is available,
/// falling back gracefully to `pacman -Ss` when no AUR helper is installed or AUR is unreachable.
pub async fn search_arch_packages(
    query: &str,
    include_aur: bool,
    limit: usize,
) -> Result<Vec<RepoSearchResult>, SystemOpsError> {
    let terms = validate_arch_search_query(query)?;
    if limit == 0 {
        return Ok(Vec::new());
    }

    let aur_bin = if include_aur {
        if command_in_path("paru") {
            Some("paru")
        } else if command_in_path("yay") {
            Some("yay")
        } else {
            None
        }
    } else {
        None
    };

    if let Some(helper) = aur_bin {
        match run_search_tool(helper, &terms).await {
            Ok((ok, code, stdout, stderr)) => {
                let mut parsed = parse_pacman_ss_output(&stdout);
                if !parsed.is_empty() {
                    parsed.truncate(limit);
                    return Ok(parsed);
                }
                // `pacman`/`paru`/`yay -Ss` exits with status 1 when 0 packages match.
                if ok || (code == 1 && stderr.is_empty()) {
                    return Ok(Vec::new());
                }
                // AUR helper failed (e.g. AUR offline): fall back gracefully to official `pacman -Ss`.
            }
            Err(_) => {
                // AUR helper timed out or errored: fall back gracefully to official `pacman -Ss`.
            }
        }
    }

    if !command_in_path("pacman") {
        return Err(SystemOpsError::CommandFailed(
            "pacman is not available in PATH".into(),
        ));
    }

    let (ok, code, stdout, stderr) = run_search_tool("pacman", &terms).await?;
    if !ok {
        if code == 1 && stderr.is_empty() {
            return Ok(Vec::new());
        }
        return Err(SystemOpsError::CommandFailed(if stderr.is_empty() {
            format!("pacman -Ss exited with status {code}")
        } else {
            stderr
        }));
    }

    let mut parsed = parse_pacman_ss_output(&stdout);
    parsed.truncate(limit);
    Ok(parsed)
}

/// Outcome returned after a privileged package installation, removal, or system upgrade.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageOpOutcome {
    pub success: bool,
    pub snapshot_created: Option<String>,
    pub summary: String,
    pub output_tail: String,
}

/// Strictly validate an Arch Linux package name (`[a-z0-9@._+-]`, non-empty, not starting with `-`,
/// length `<= 128`).
pub fn validate_arch_package_name(name: &str) -> Result<(), SystemOpsError> {
    if name.is_empty() || name.len() > 128 {
        return Err(SystemOpsError::Validation(format!(
            "invalid Arch package name '{name}': length must be 1..=128"
        )));
    }
    if name.starts_with('-') {
        return Err(SystemOpsError::Validation(format!(
            "invalid Arch package name '{name}': must not start with '-'"
        )));
    }
    if !name
        .bytes()
        .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'@' | b'.' | b'_' | b'+' | b'-'))
    {
        return Err(SystemOpsError::Validation(format!(
            "invalid Arch package name '{name}': forbidden character (expected [a-z0-9@._+-])"
        )));
    }
    Ok(())
}

/// Return `true` if `name` is a protected core OS, kernel, desktop, or privilege package whose
/// uninstallation must be blocked to prevent rendering the Arch system unbootable or unusable.
pub fn is_protected_core_package(name: &str) -> bool {
    let trimmed = name.trim();
    PROTECTED_CORE_PACKAGES.contains(&trimmed)
}

fn validate_and_dedup_package_list(packages: &[String]) -> Result<Vec<String>, SystemOpsError> {
    let mut clean = Vec::with_capacity(packages.len());
    for raw in packages {
        validate_arch_package_name(raw)?;
        if !clean.iter().any(|existing| existing == raw) {
            clean.push(raw.clone());
        }
    }
    if clean.is_empty() {
        return Err(SystemOpsError::Validation(
            "at least one package name must be provided".into(),
        ));
    }
    Ok(clean)
}

/// Build the validated `pkexec` argument vector for official package installation:
/// `pacman -Syu --needed --noconfirm -- <pkgs...>` (never partial-upgrade `-Sy`).
pub fn build_polkit_install_packages_args(
    packages: &[String],
) -> Result<Vec<String>, SystemOpsError> {
    let clean = validate_and_dedup_package_list(packages)?;
    let mut args = vec![
        "pacman".to_string(),
        "-Syu".to_string(),
        "--needed".to_string(),
        "--noconfirm".to_string(),
        "--".to_string(),
    ];
    args.extend(clean);
    Ok(args)
}

/// Build the validated `pkexec` argument vector for safe package removal:
/// `pacman -Rn --noconfirm -- <pkgs...>` (strictly `-Rn`, never `-Rns`, blocking protected core packages).
pub fn build_polkit_uninstall_packages_args(
    packages: &[String],
) -> Result<Vec<String>, SystemOpsError> {
    let clean = validate_and_dedup_package_list(packages)?;
    for pkg in &clean {
        if is_protected_core_package(pkg) {
            return Err(SystemOpsError::PermissionDenied(format!(
                "refusing to uninstall protected core package '{pkg}'"
            )));
        }
    }
    let mut args = vec![
        "pacman".to_string(),
        "-Rn".to_string(),
        "--noconfirm".to_string(),
        "--".to_string(),
    ];
    args.extend(clean);
    Ok(args)
}

/// Build the `pkexec` argument vector for creating a pre-upgrade Snapper `root` snapshot.
pub fn build_polkit_snapper_pre_upgrade_args() -> Vec<String> {
    vec![
        "snapper".to_string(),
        "-c".to_string(),
        "root".to_string(),
        "create".to_string(),
        "--print-number".to_string(),
        "--description".to_string(),
        "NiriDesk Studio Pre-Upgrade".to_string(),
    ]
}

/// Build the `pkexec` argument vector for a full Arch system upgrade (`pacman -Syu --noconfirm`).
pub fn build_polkit_system_upgrade_args() -> Vec<String> {
    vec![
        "pacman".to_string(),
        "-Syu".to_string(),
        "--noconfirm".to_string(),
    ]
}

fn format_output_tail(stdout: &[u8], stderr: &[u8]) -> String {
    let out_s = strip_ansi_escapes(&String::from_utf8_lossy(stdout));
    let err_s = strip_ansi_escapes(&String::from_utf8_lossy(stderr));

    let mut combined = String::new();
    if !out_s.trim().is_empty() {
        combined.push_str(out_s.trim_end());
    }
    if !err_s.trim().is_empty() {
        if !combined.is_empty() {
            combined.push('\n');
        }
        combined.push_str(err_s.trim_end());
    }

    let lines: Vec<&str> = combined.lines().collect();
    let start_idx = lines.len().saturating_sub(MAX_OUTPUT_TAIL_LINES);
    let tail_joined = lines[start_idx..].join("\n");
    if tail_joined.len() <= MAX_OUTPUT_TAIL_BYTES {
        return tail_joined;
    }

    // Clamp cleanly on a UTF-8 char boundary from the tail.
    let mut byte_start = tail_joined.len().saturating_sub(MAX_OUTPUT_TAIL_BYTES);
    while byte_start < tail_joined.len() && !tail_joined.is_char_boundary(byte_start) {
        byte_start += 1;
    }
    tail_joined[byte_start..].to_string()
}

/// Install official Arch packages via Polkit using `pkexec pacman -Syu --needed --noconfirm -- <pkgs>`
/// (never partial-upgrade `-Sy`), with a `600s` timeout.
pub async fn install_official_packages_via_polkit(
    packages: &[String],
) -> Result<PackageOpOutcome, SystemOpsError> {
    let args = build_polkit_install_packages_args(packages)?;
    if !command_in_path("pacman") {
        return Err(SystemOpsError::CommandFailed(
            "pacman is not available in PATH".into(),
        ));
    }
    let count = args.len().saturating_sub(5);
    let cap = run_pkexec_captured(
        &args,
        POLKIT_PACKAGE_OP_TIMEOUT,
        "pacman official package install",
    )
    .await?;
    let output_tail = format_output_tail(&cap.stdout, &cap.stderr);
    let summary = if cap.success {
        format!("Installed/synced {count} official package(s)")
    } else {
        format!("pacman install exited with status {}", cap.code)
    };
    Ok(PackageOpOutcome {
        success: cap.success,
        snapshot_created: None,
        summary,
        output_tail,
    })
}

/// Uninstall non-core Arch packages via Polkit using `pkexec pacman -Rn --noconfirm -- <pkgs>`
/// (strictly `-Rn`, never `-Rns`, and blocks all [`is_protected_core_package`] packages).
pub async fn uninstall_packages_via_polkit(
    packages: &[String],
) -> Result<PackageOpOutcome, SystemOpsError> {
    let args = build_polkit_uninstall_packages_args(packages)?;
    if !command_in_path("pacman") {
        return Err(SystemOpsError::CommandFailed(
            "pacman is not available in PATH".into(),
        ));
    }
    let count = args.len().saturating_sub(4);
    let cap = run_pkexec_captured(&args, POLKIT_PACKAGE_OP_TIMEOUT, "pacman package removal")
        .await?;
    let output_tail = format_output_tail(&cap.stdout, &cap.stderr);
    let summary = if cap.success {
        format!("Uninstalled {count} package(s) cleanly")
    } else {
        format!("pacman uninstall exited with status {}", cap.code)
    };
    Ok(PackageOpOutcome {
        success: cap.success,
        snapshot_created: None,
        summary,
        output_tail,
    })
}

async fn snapper_has_root_config() -> bool {
    if !command_in_path("snapper") {
        return false;
    }
    if let Ok(Ok(out)) = tokio::time::timeout(
        SHORT_PROBE_TIMEOUT,
        Command::new("snapper")
            .args(["--jsonout", "list-configs"])
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
        && out.status.success()
    {
        let configs = parse_snapper_configs_json(&String::from_utf8_lossy(&out.stdout));
        if configs.iter().any(|c| c == "root") {
            return true;
        }
    }
    // Fallback if `/etc/snapper/configs` requires root to read config contents but the file node exists.
    fs::metadata(SNAPPER_ROOT_CONFIG_PATH).is_ok()
}

/// Perform a full Arch Linux system upgrade (`pkexec pacman -Syu --noconfirm`), optionally creating
/// a Snapper `root` pre-upgrade snapshot first when `snapper` and a `root` config exist.
pub async fn run_safe_system_upgrade_via_polkit(
    create_snapper_snapshot: bool,
) -> Result<PackageOpOutcome, SystemOpsError> {
    if !command_in_path("pacman") {
        return Err(SystemOpsError::CommandFailed(
            "pacman is not available in PATH".into(),
        ));
    }

    let mut snapshot_created: Option<String> = None;
    if create_snapper_snapshot && snapper_has_root_config().await {
        let snap_args = build_polkit_snapper_pre_upgrade_args();
        let snap_num =
            run_pkexec_strict(&snap_args, POLKIT_SHORT_TIMEOUT, "snapper pre-upgrade snapshot")
                .await?;
        let trimmed = snap_num.trim();
        if !trimmed.is_empty() {
            snapshot_created = Some(trimmed.to_string());
        }
    }

    let upgrade_args = build_polkit_system_upgrade_args();
    let cap = run_pkexec_captured(
        &upgrade_args,
        POLKIT_PACKAGE_OP_TIMEOUT,
        "pacman full system upgrade",
    )
    .await?;
    let output_tail = format_output_tail(&cap.stdout, &cap.stderr);
    let summary = match (cap.success, snapshot_created.as_deref()) {
        (true, Some(id)) => {
            format!("Created Snapper root snapshot #{id} and completed system upgrade")
        }
        (true, None) => "Completed full system upgrade".to_string(),
        (false, Some(id)) => format!(
            "Created Snapper root snapshot #{id}, but system upgrade exited with status {}",
            cap.code
        ),
        (false, None) => format!("System upgrade exited with status {}", cap.code),
    };

    Ok(PackageOpOutcome {
        success: cap.success,
        snapshot_created,
        summary,
        output_tail,
    })
}
