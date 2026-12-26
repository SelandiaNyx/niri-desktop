//! Containment validation, protected `/etc` auth/credential guards, and bounded
//! `O_NOFOLLOW | O_NONBLOCK` UTF-8 reading for `arch_maintenance::pac_files`.
//!
//! - **What this file owns**: Parent-dir traversal detection, `.pacnew`/`.pacsave` suffix parsing,
//!   zero-TOCTOU bounded UTF-8 file reads, strict containment checks inside `etc_root`, and
//!   defense-in-depth guards for `/etc/{shadow,passwd,sudoers,polkit-1,crypttab}` and siblings.
//! - **Explicitly does NOT touch**: Directory traversal (`scanner.rs`), Polkit argv generation
//!   (`resolve.rs`), or display-string Bidi sanitization (`sanitize.rs`).
//! - **Safety boundaries**: Rejects relative paths, `..` traversal, NUL bytes, symlinked targets,
//!   `.pacnew` names resolving to `.`/`..`, and directory escapes beyond `canonicalize(etc_root)`.

use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use crate::system_ops::SystemOpsError;
use crate::system_ops::config_manager::is_sensitive_etc_path;

use super::{MAX_PAC_FILE_BYTES, PacFileKind};

/// Protected directory names under `/etc` blocked from automated `.pacnew` overwrite.
const PROTECTED_ETC_DIRS: &[&str] = &["sudoers.d", "polkit-1", "pam.d", "security", "sshd_config.d"];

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
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::arch_maintenance) enum PacReadIssue {
    PermissionDenied,
    BinaryOrOversized,
    Unreadable,
}

/// Return `true` if `path` contains any `..` (`Component::ParentDir`) segment.
pub(in crate::arch_maintenance) fn has_parent_dir_traversal(path: &Path) -> bool {
    path.components()
        .any(|c| matches!(c, Component::ParentDir))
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
        {
            return true;
        }
    }
    false
}

/// Strictly validate that `pac_path` is a safe, non-symlink regular `.pacnew`/`.pacsave` file
/// strictly inside `etc_root` (zero `..` traversal and zero symlink escapes), returning
/// `(validated_pac_path, derived_live_path)`.
pub fn validate_etc_pac_path(
    etc_root: &Path,
    pac_path: &Path,
    expected_kind: Option<PacFileKind>,
) -> Result<(PathBuf, PathBuf), SystemOpsError> {
    if !etc_root.is_absolute() || !pac_path.is_absolute() {
        return Err(SystemOpsError::PermissionDenied(
            "pacnew/pacsave path and /etc root must be absolute".into(),
        ));
    }
    if has_parent_dir_traversal(etc_root) || has_parent_dir_traversal(pac_path) {
        return Err(SystemOpsError::PermissionDenied(
            "refusing '..' path traversal in /etc pacnew operation".into(),
        ));
    }
    if etc_root.as_os_str().as_encoded_bytes().contains(&0)
        || pac_path.as_os_str().as_encoded_bytes().contains(&0)
    {
        return Err(SystemOpsError::Validation(
            "path contains NUL byte".into(),
        ));
    }
    if pac_path.as_os_str().as_encoded_bytes().ends_with(b"/") {
        return Err(SystemOpsError::Validation(
            "pacnew/pacsave path must not end with '/'".into(),
        ));
    }
    if !pac_path.starts_with(etc_root) {
        return Err(SystemOpsError::PermissionDenied(format!(
            "refusing access outside {}: {}",
            etc_root.display(),
            pac_path.display()
        )));
    }

    let Some(fname) = pac_path.file_name().and_then(|s| s.to_str()) else {
        return Err(SystemOpsError::Validation(
            "missing pacnew/pacsave file name".into(),
        ));
    };
    let Some((kind, live_name)) = detect_pac_kind_and_live_name(fname) else {
        return Err(SystemOpsError::Validation(format!(
            "expected *.pacnew or *.pacsave filename, got {fname}"
        )));
    };
    if let Some(req_kind) = expected_kind
        && kind != req_kind
    {
        return Err(SystemOpsError::Validation(format!(
            "action requires {} file, got {}",
            req_kind.suffix(),
            pac_path.display()
        )));
    }

    let canon_etc = fs::canonicalize(etc_root).map_err(|_| {
        SystemOpsError::PermissionDenied(format!(
            "unable to canonicalize {}",
            etc_root.display()
        ))
    })?;
    let parent = pac_path.parent().ok_or_else(|| {
        SystemOpsError::PermissionDenied("missing parent directory under /etc".into())
    })?;
    let canon_parent = fs::canonicalize(parent).map_err(|_| {
        SystemOpsError::PermissionDenied(format!(
            "unreadable or missing parent directory {}",
            parent.display()
        ))
    })?;
    let rel_parent = parent.strip_prefix(etc_root).map_err(|_| {
        SystemOpsError::PermissionDenied(format!(
            "parent directory escaped {}: {}",
            etc_root.display(),
            pac_path.display()
        ))
    })?;
    if !canon_parent.starts_with(&canon_etc) || canon_parent != canon_etc.join(rel_parent) {
        return Err(SystemOpsError::PermissionDenied(format!(
            "refusing symlinked ancestor or escape under {}: {}",
            etc_root.display(),
            pac_path.display()
        )));
    }
    if pac_path.to_str().is_none() {
        return Err(SystemOpsError::Validation(
            "pacnew/pacsave path must be valid UTF-8".into(),
        ));
    }

    let meta = fs::symlink_metadata(pac_path)?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(SystemOpsError::PermissionDenied(format!(
            "pacnew/pacsave target must be a regular non-symlink file: {}",
            pac_path.display()
        )));
    }

    let live_path = pac_path.with_file_name(live_name);
    if has_parent_dir_traversal(&live_path)
        || !live_path.starts_with(etc_root)
        || live_path.to_str().is_none()
    {
        return Err(SystemOpsError::PermissionDenied(format!(
            "derived live config path escaped {} or is non-UTF-8: {}",
            etc_root.display(),
            live_path.display()
        )));
    }

    Ok((pac_path.to_path_buf(), live_path))
}
