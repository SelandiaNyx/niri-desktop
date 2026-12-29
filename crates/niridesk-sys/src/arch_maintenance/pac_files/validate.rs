//! Lexical guards for residual configuration names and private categories.
//! Valid names convey no authority. pair.rs independently pins the containing
//! directory and both public files for a requested comparison.
//! The legacy bounded text reader is shared with unrelated backup tools.

use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use crate::system_ops::SystemOpsError;
use crate::system_ops::config_manager::is_sensitive_etc_path;

use super::{MAX_DISPLAY_PATH_CHARS, MAX_PAC_FILE_BYTES, PacFileKind, sanitize_display_path};

/// Protected directory names under `/etc` blocked from automated `.pacnew` overwrite.
const PROTECTED_ETC_DIRS: &[&str] = &[
    "sudoers.d",
    "polkit-1",
    "pam.d",
    "security",
    "sshd_config.d",
    "ssh",
    "gnupg",
    "wireguard",
    "openvpn",
    "strongswan",
    "swanctl",
    "ipsec.d",
    "luks-keys",
    "system-connections",
    "private",
    "iwd",
    "wpa_supplicant",
    "secrets",
    "secrets.d",
    "krb5",
    "samba",
    "sasl2",
    "tpm2-tss",
    "keyrings",
    "openconnect",
    "credstore",
];

/// Protected credential/authentication/boot filenames blocked from automated `.pacnew` overwrite.
const PROTECTED_ETC_NAMES: &[&str] = &[
    "shadow",
    "shadow-",
    "gshadow",
    "gshadow-",
    "opasswd",
    "passwd",
    "passwd-",
    "group",
    "group-",
    "sudoers",
    "master.passwd",
    "crypttab",
    "krb5.keytab",
    "ipsec.secrets",
    "login.defs",
    "login.access",
    "pam.conf",
    "smbpasswd",
    "sasl_passwd",
    "netrc",
    ".netrc",
    "environment",
    "wpa_supplicant.conf",
    "gshadow~",
    "shadow~",
    "vconsole.key",
    "passwd~",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::arch_maintenance) enum PacReadIssue {
    PermissionDenied,
    BinaryOrOversized,
    Unreadable,
}

/// Return `true` if `path` contains any `..` (`Component::ParentDir`) segment.
pub(in crate::arch_maintenance) fn has_parent_dir_traversal(path: &Path) -> bool {
    path.components().any(|c| matches!(c, Component::ParentDir))
}

/// Parse a `*.pacnew` or `*.pacsave` file name into `(kind, live_file_name)`.
///
/// Rejects empty stems (`.pacnew`) as well as degenerate `.` / `..` stems.
pub(super) fn detect_pac_kind_and_live_name(file_name: &str) -> Option<(PacFileKind, String)> {
    for (suffix, kind) in [
        (".pacnew", PacFileKind::Pacnew),
        (".pacsave", PacFileKind::Pacsave),
    ] {
        if let Some(stem) = file_name.strip_suffix(suffix)
            && !stem.is_empty()
            && stem != "."
            && stem != ".."
            && !stem.ends_with(".pacnew")
            && !stem.ends_with(".pacsave")
            && !stem.ends_with(".pacorig")
        {
            return Some((kind, stem.to_string()));
        }
    }
    None
}

/// Read a UTF-8 regular file bounded to `MAX_PAC_FILE_BYTES` via `O_NONBLOCK` (and `O_NOFOLLOW`
/// when `reject_symlink` is `true`) using `fstat` on the opened descriptor for zero TOCTOU.
pub(in crate::arch_maintenance) fn read_utf8_file_bounded(
    path: &Path,
    reject_symlink: bool,
) -> Result<String, PacReadIssue> {
    let bytes = crate::fs_safe::read_bytes_bounded_strict(path, MAX_PAC_FILE_BYTES, reject_symlink)
        .map_err(|e| match e.kind() {
            ErrorKind::PermissionDenied => PacReadIssue::PermissionDenied,
            ErrorKind::InvalidData => PacReadIssue::BinaryOrOversized,
            _ => PacReadIssue::Unreadable,
        })?;
    String::from_utf8(bytes).map_err(|_| PacReadIssue::BinaryOrOversized)
}

/// Return `true` if `path` (evaluated relative to `etc_root` when contained inside it) points to
/// a protected authentication, privilege, or encryption file/directory such as
/// `/etc/{shadow,passwd,sudoers,polkit-1,crypttab}` or any path flagged by `is_sensitive_etc_path`.
pub(super) fn is_protected_pac_path(etc_root: &Path, path: &Path) -> bool {
    let rel = path.strip_prefix(etc_root).unwrap_or(path);
    if is_sensitive_etc_path(rel) {
        return true;
    }
    for comp in rel.components() {
        let lower = comp.as_os_str().to_string_lossy().to_ascii_lowercase();
        let base_no_pac = lower
            .strip_suffix(".pacnew")
            .or_else(|| lower.strip_suffix(".pacsave"))
            .unwrap_or(&lower);
        if PROTECTED_ETC_DIRS.contains(&lower.as_str())
            || PROTECTED_ETC_NAMES.contains(&lower.as_str())
            || PROTECTED_ETC_NAMES.contains(&base_no_pac)
            || PROTECTED_ETC_DIRS.contains(&base_no_pac)
            || [
                "shadow.",
                "gshadow.",
                "passwd.",
                "group.",
                "sudoers.",
                "ssh_host_",
                "id_",
            ]
            .iter()
            .any(|prefix| base_no_pac.starts_with(prefix))
            || [
                ".pem", ".key", ".p12", ".pfx", ".gpg", ".keytab", ".kdbx", ".secrets", ".env",
            ]
            .iter()
            .any(|suffix| base_no_pac.ends_with(suffix))
            || ["password", "credential", "secret", "token", "private_key"]
                .iter()
                .any(|part| base_no_pac.contains(part))
        {
            return true;
        }
    }
    false
}

/// Derive the only acceptable pair from exact, displayable names. Rust Path
/// equality alone folds repeated separators and "." which would hide aliases.
pub(super) fn names(
    root: &Path,
    candidate: &Path,
    expected: Option<PacFileKind>,
) -> Option<(PathBuf, PathBuf)> {
    for path in [root, candidate] {
        if !path.is_absolute()
            || has_parent_dir_traversal(path)
            || path.components().collect::<PathBuf>().as_os_str() != path.as_os_str()
        {
            return None;
        }
    }
    let (kind, name) = detect_pac_kind_and_live_name(candidate.file_name()?.to_str()?)?;
    if expected.is_some_and(|e| e != kind) {
        return None;
    }
    let live = candidate.with_file_name(name);
    for path in [candidate, &live] {
        let rel = path.strip_prefix(root).ok()?.to_str()?;
        if sanitize_display_path(rel, MAX_DISPLAY_PATH_CHARS) != rel
            || is_protected_pac_path(root, path)
        {
            return None;
        }
    }
    Some((candidate.to_owned(), live))
}

/// Metadata-only containment check. A successful result is not a capability
/// to open or replace a file and never gets passed to a privileged program.
pub fn validate_etc_pac_path(
    etc_root: &Path,
    pac_path: &Path,
    expected_kind: Option<PacFileKind>,
) -> Result<(PathBuf, PathBuf), SystemOpsError> {
    let denied = || SystemOpsError::PermissionDenied("unsafe package configuration".into());
    let files = names(etc_root, pac_path, expected_kind).ok_or_else(denied)?;
    super::pair::validate_metadata(etc_root, &files.0, &files.1).ok_or_else(denied)?;
    Ok(files)
}
