//! Arch Package/Query Validators, Core-OS Removal Guard, and Safe Argument Builders
//! for `app_store_and_netsec::repo_upgrade`.
//!
//! - **What this file owns**:
//!   - `PROTECTED_CORE_PACKAGES` (38 base, kernel, boot-chain, desktop, and privilege packages)
//!     and `is_protected_core_package`.
//!   - Strict validation for search queries (`validate_arch_search_query`), package names
//!     (`validate_arch_package_name`), and deduplicated batch lists (`validate_and_dedup_package_list`).
//!   - Pure argument-vector builders for search (`-Ss --color never --`), official install
//!     (`-S --needed --noconfirm --`), safe removal (`-R --noconfirm --`), Snapper pre-upgrade
//!     snapshot creation, and full system upgrade (`-Syu --noconfirm`).
//! - **Explicitly does NOT touch**: Subprocess spawning, output parsing, or Polkit execution.
//! - **Safety & fault-isolation boundaries**:
//!   - NEVER emits Arch partial-upgrade flags (`-Sy <pkg>`) or cascade removal (`-Rns`).
//!   - Always inserts `--` end-of-options before search terms and package names.
//!   - Rejects Unicode Bidi/invisible format marks, control chars, leading `-` or `.`, and
//!     unbounded query/package batch lengths before any subprocess is spawned.

use crate::system_ops::SystemOpsError;

use super::sanitize::is_bidi_or_format_char;

/// Maximum UTF-8 byte length accepted for a live repository/AUR search query.
pub(super) const MAX_SEARCH_QUERY_BYTES: usize = 128;
/// Maximum whitespace-separated search terms forwarded to `pacman`/`paru`/`yay -Ss`.
pub(super) const MAX_SEARCH_TERMS: usize = 16;
/// Maximum byte length accepted for a single Arch Linux package name.
pub(super) const MAX_PACKAGE_NAME_LEN: usize = 128;
/// Maximum unique packages allowed in a single privileged install/uninstall operation.
pub(super) const MAX_PACKAGES_PER_OP: usize = 128;

/// Critical base, kernel, boot-chain, desktop, and privilege packages protected from accidental
/// uninstallation.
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

/// Validate a live package search query (non-empty, `<= 128` bytes, `<= 16` terms, no leading `-`
/// on any token, and zero control or Unicode Bidi/invisible format characters).
pub fn validate_arch_search_query(query: &str) -> Result<Vec<String>, SystemOpsError> {
    if query
        .chars()
        .any(|c| c.is_control() || is_bidi_or_format_char(c))
    {
        return Err(SystemOpsError::Validation(
            "package search query contains forbidden control or format characters".into(),
        ));
    }
    let trimmed = query.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_SEARCH_QUERY_BYTES {
        return Err(SystemOpsError::Validation(
            "package search query must be between 1 and 128 bytes".into(),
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
    if terms.is_empty() || terms.len() > MAX_SEARCH_TERMS {
        return Err(SystemOpsError::Validation(format!(
            "package search query must contain between 1 and {MAX_SEARCH_TERMS} terms"
        )));
    }
    if terms.iter().any(|t| t.starts_with('-')) {
        return Err(SystemOpsError::Validation(
            "package search terms must not start with '-'".into(),
        ));
    }
    Ok(terms)
}

/// Strictly validate an Arch Linux package name (`[a-z0-9@._+-]`, length `1..=128`, and not
/// starting with `-` or `.` per `makepkg`/ALPM naming rules).
pub fn validate_arch_package_name(name: &str) -> Result<(), SystemOpsError> {
    if name.is_empty() || name.len() > MAX_PACKAGE_NAME_LEN {
        return Err(SystemOpsError::Validation(format!(
            "invalid Arch package name '{name}': length must be 1..={MAX_PACKAGE_NAME_LEN}"
        )));
    }
    if name.starts_with('-') || name.starts_with('.') {
        return Err(SystemOpsError::Validation(format!(
            "invalid Arch package name '{name}': must not start with '-' or '.'"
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

pub(super) fn validate_and_dedup_package_list(
    packages: &[String],
) -> Result<Vec<String>, SystemOpsError> {
    let mut clean = Vec::with_capacity(packages.len().min(MAX_PACKAGES_PER_OP));
    for raw in packages {
        validate_arch_package_name(raw)?;
        if !clean.iter().any(|existing| existing == raw) {
            if clean.len() >= MAX_PACKAGES_PER_OP {
                return Err(SystemOpsError::Validation(format!(
                    "at most {MAX_PACKAGES_PER_OP} unique packages may be processed per operation"
                )));
            }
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

/// Build the argument vector for read-only repository/AUR search with `--` end-of-options.
pub(super) fn build_search_args(terms: &[String]) -> Vec<String> {
    let mut args = vec![
        "-Ss".to_string(),
        "--color".to_string(),
        "never".to_string(),
        "--".to_string(),
    ];
    args.extend(terms.iter().cloned());
    args
}

/// Build the validated `pkexec` argument vector for official package installation:
/// `pacman -S --needed --noconfirm -- <pkgs...>` (never partial-upgrade `-Sy`).
pub fn build_polkit_install_packages_args(
    packages: &[String],
) -> Result<Vec<String>, SystemOpsError> {
    let clean = validate_and_dedup_package_list(packages)?;
    let mut args = vec![
        "pacman".to_string(),
        "-S".to_string(),
        "--needed".to_string(),
        "--noconfirm".to_string(),
        "--".to_string(),
    ];
    args.extend(clean);
    Ok(args)
}

/// Build the validated `pkexec` argument vector for safe package removal:
/// `pacman -R --noconfirm -- <pkgs...>` (strictly `-R`, never `-Rns`, blocking protected core
/// packages).
pub fn build_polkit_uninstall_packages_args(
    packages: &[String],
) -> Result<Vec<String>, SystemOpsError> {
    let clean = validate_removal_targets(packages)?;
    let mut args = vec![
        "pacman".to_string(),
        "-R".to_string(),
        "--noconfirm".to_string(),
        "--".to_string(),
    ];
    args.extend(clean);
    Ok(args)
}

/// Both simulation and execution must apply the same validation before launching pacman.
/// Plain `-R` keeps dependency checks and pacman’s regular backup-file policy enabled.
pub(super) fn validate_removal_targets(packages: &[String]) -> Result<Vec<String>, SystemOpsError> {
    let clean = validate_and_dedup_package_list(packages)?;
    for pkg in &clean {
        if is_protected_core_package(pkg) {
            return Err(SystemOpsError::PermissionDenied(format!(
                "refusing to uninstall protected core package '{pkg}'"
            )));
        }
    }
    Ok(clean)
}

/// Build the `pkexec` argument vector for creating a pre-upgrade Snapper `root` snapshot.
pub fn build_polkit_snapper_pre_upgrade_args() -> Vec<String> {
    snapshot_args("root")
}

pub(super) fn snapshot_args(config: &str) -> Vec<String> {
    vec![
        "snapper".to_string(),
        "-c".to_string(),
        config.to_string(),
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
