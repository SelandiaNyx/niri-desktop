//! Arch `.pacnew` / `.pacsave` bounded `/etc` scanner, containment validator, and safe
//! Polkit-authenticated transactional resolver.
//!
//! - **What this file owns**: Discovering `*.pacnew` / `*.pacsave` files up to bounded depth and
//!   entry count, pairing them with live configs, generating unified diffs, backing up before
//!   mutation, and building `pkexec` arguments.
//! - **Explicitly does NOT touch**: Kernel modules (`kernel_modules.rs`) or backup archive
//!   pruning (`config_backups.rs`).
//! - **Safety boundaries**: Never follows symlinks, rejects `..` traversal, blocks automated
//!   overwrite of sensitive authentication/credential files, and skips unreadable root-only subdirs.

use std::collections::VecDeque;
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::db::state_root_dir;
use crate::system_ops::config_manager::is_sensitive_etc_path;
use crate::system_ops::{
    ConfigBackupMeta, SystemOpsError, create_config_backup_bytes, ensure_command_available,
    generate_unified_diff, run_pkexec_args,
};

pub const ETC_ROOT_PATH: &str = "/etc";
pub const PACNEW_SCAN_MAX_DEPTH: usize = 4;
pub const PACNEW_SCAN_MAX_ENTRIES: usize = 16_384;
const MAX_PAC_FILE_BYTES: usize = 1024 * 1024;

const APPLY_PACNEW_PKEXEC_SCRIPT: &str = "[ -f \"$1\" ] && [ ! -L \"$1\" ] && [ ! -d \"$2\" ] && [ ! -L \"$2\" ] && if [ -e \"$2\" ]; then chmod --reference=\"$2\" \"$1\" && chown --reference=\"$2\" \"$1\"; fi && mv -f \"$1\" \"$2\"";

/// Package-upgrade residual config file type under `/etc`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PacFileKind {
    Pacnew,
    Pacsave,
}

impl PacFileKind {
    pub const fn suffix(self) -> &'static str {
        match self {
            Self::Pacnew => ".pacnew",
            Self::Pacsave => ".pacsave",
        }
    }
}

/// Discovered `.pacnew` or `.pacsave` file paired with its live target under `/etc`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PacFileEntry {
    pub kind: PacFileKind,
    pub pac_path: PathBuf,
    pub live_path: PathBuf,
    pub relative_pac_path: String,
    pub relative_live_path: String,
    pub live_exists: bool,
    pub requires_root_read: bool,
    pub is_binary: bool,
    pub is_sensitive_auth: bool,
    pub identical: bool,
    pub diff_text: Option<String>,
}

/// Summary report returned by [`scan_pac_files`] / [`scan_pac_files_in`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PacScanReport {
    pub entries: Vec<PacFileEntry>,
    pub skipped_unreadable_dirs: usize,
    pub scanned_entries: usize,
    pub truncated_by_limit: bool,
}

pub(super) fn has_parent_dir_traversal(path: &Path) -> bool {
    path.components()
        .any(|c| matches!(c, Component::ParentDir))
}

fn detect_pac_kind_and_live_name(file_name: &str) -> Option<(PacFileKind, String)> {
    if let Some(stem) = file_name.strip_suffix(".pacnew")
        && !stem.is_empty()
    {
        return Some((PacFileKind::Pacnew, stem.to_string()));
    }
    if let Some(stem) = file_name.strip_suffix(".pacsave")
        && !stem.is_empty()
    {
        return Some((PacFileKind::Pacsave, stem.to_string()));
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PacReadIssue {
    PermissionDenied,
    BinaryOrOversized,
    Unreadable,
}

pub(super) fn read_utf8_file_bounded(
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

/// Scan host `/etc` (bounded depth `4`, bounded entries `16_384`) for `*.pacnew` and `*.pacsave`.
pub fn scan_pac_files() -> PacScanReport {
    scan_pac_files_in(Path::new(ETC_ROOT_PATH))
}

/// Scan `etc_root` using the default depth (`4`) and entry-count (`16_384`) bounds.
pub fn scan_pac_files_in(etc_root: &Path) -> PacScanReport {
    scan_pac_files_in_with_limits(etc_root, PACNEW_SCAN_MAX_DEPTH, PACNEW_SCAN_MAX_ENTRIES)
}

/// Testable bounded recursive scanner for `*.pacnew` and `*.pacsave` files under `etc_root`.
///
/// Silently skips permission-denied root-only subdirectories and never follows directory symlinks
/// or symlinks escaping `etc_root`.
pub fn scan_pac_files_in_with_limits(
    etc_root: &Path,
    max_depth: usize,
    max_entries: usize,
) -> PacScanReport {
    let mut report = PacScanReport::default();
    let Ok(canon_etc) = fs::canonicalize(etc_root) else {
        return report;
    };
    if !canon_etc.is_dir() || max_entries == 0 {
        return report;
    }

    let mut queue: VecDeque<(PathBuf, usize)> = VecDeque::new();
    queue.push_back((etc_root.to_path_buf(), 0));

    while let Some((dir, depth)) = queue.pop_front() {
        if report.scanned_entries >= max_entries {
            report.truncated_by_limit = true;
            break;
        }
        let Ok(canon_dir) = fs::canonicalize(&dir) else {
            continue;
        };
        if !canon_dir.starts_with(&canon_etc) {
            continue;
        }

        let read_dir = match fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(err) => {
                if err.kind() == ErrorKind::PermissionDenied {
                    report.skipped_unreadable_dirs += 1;
                }
                continue;
            }
        };

        let mut children: Vec<PathBuf> = read_dir.flatten().map(|e| e.path()).collect();
        children.sort();

        for path in children {
            if report.scanned_entries >= max_entries {
                report.truncated_by_limit = true;
                break;
            }
            report.scanned_entries += 1;

            if has_parent_dir_traversal(&path) || !path.starts_with(etc_root) {
                continue;
            }
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            // Never follow symlinks during `/etc` scan to prevent cycles or out-of-tree escapes.
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                if depth < max_depth {
                    queue.push_back((path, depth + 1));
                }
                continue;
            }
            if !meta.is_file() {
                continue;
            }

            let Some(fname) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            let Some((kind, live_name)) = detect_pac_kind_and_live_name(fname) else {
                continue;
            };

            let live_path = path.with_file_name(&live_name);
            if has_parent_dir_traversal(&live_path) || !live_path.starts_with(etc_root) {
                continue;
            }

            let rel_pac = path
                .strip_prefix(etc_root)
                .unwrap_or(&path)
                .to_string_lossy()
                .into_owned();
            let rel_live = live_path
                .strip_prefix(etc_root)
                .unwrap_or(&live_path)
                .to_string_lossy()
                .into_owned();
            let is_sensitive_auth = is_sensitive_etc_path(&path) || is_sensitive_etc_path(&live_path);

            let live_meta = fs::symlink_metadata(&live_path).ok();
            let live_exists = live_meta.is_some();
            let live_escapes_etc = live_meta.as_ref().is_some_and(|m| {
                m.file_type().is_symlink()
                    && fs::canonicalize(&live_path).map_or(true, |c| !c.starts_with(&canon_etc))
            });
            if live_escapes_etc {
                continue;
            }

            let mut requires_root_read = false;
            let mut is_binary = false;
            let mut identical = false;
            let mut diff_text = None;

            match read_utf8_file_bounded(&path, true) {
                Ok(pac_txt) => {
                    if live_exists {
                        match read_utf8_file_bounded(&live_path, false) {
                            Ok(live_txt) => {
                                identical = live_txt == pac_txt;
                                diff_text = Some(generate_unified_diff(
                                    &live_txt,
                                    &pac_txt,
                                    &rel_live,
                                ));
                            }
                            Err(PacReadIssue::PermissionDenied) => {
                                requires_root_read = true;
                            }
                            Err(PacReadIssue::BinaryOrOversized) => {
                                is_binary = true;
                            }
                            Err(PacReadIssue::Unreadable) => {}
                        }
                    } else {
                        diff_text = Some(generate_unified_diff("", &pac_txt, &rel_live));
                    }
                }
                Err(PacReadIssue::PermissionDenied) => {
                    requires_root_read = true;
                }
                Err(PacReadIssue::BinaryOrOversized) => {
                    is_binary = true;
                }
                Err(PacReadIssue::Unreadable) => {}
            }

            report.entries.push(PacFileEntry {
                kind,
                pac_path: path,
                live_path,
                relative_pac_path: rel_pac,
                relative_live_path: rel_live,
                live_exists,
                requires_root_read,
                is_binary,
                is_sensitive_auth,
                identical,
                diff_text,
            });
        }
    }

    report
        .entries
        .sort_by(|a, b| a.relative_pac_path.cmp(&b.relative_pac_path));
    report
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
    if pac_path.to_string_lossy().contains('\0') {
        return Err(SystemOpsError::Validation(
            "path contains NUL byte".into(),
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
    if !canon_parent.starts_with(&canon_etc) {
        return Err(SystemOpsError::PermissionDenied(format!(
            "refusing symlink escape outside {}: {}",
            etc_root.display(),
            pac_path.display()
        )));
    }

    let meta = fs::symlink_metadata(pac_path)?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(SystemOpsError::PermissionDenied(format!(
            "pacnew/pacsave target must be a regular non-symlink file: {}",
            pac_path.display()
        )));
    }

    let live_path = pac_path.with_file_name(live_name);
    if has_parent_dir_traversal(&live_path) || !live_path.starts_with(etc_root) {
        return Err(SystemOpsError::PermissionDenied(format!(
            "derived live config path escaped {}: {}",
            etc_root.display(),
            live_path.display()
        )));
    }

    Ok((pac_path.to_path_buf(), live_path))
}

fn sanitize_pac_backup_spec_id(etc_root: &Path, path: &Path, role: &str) -> String {
    let rel = path
        .strip_prefix(etc_root)
        .unwrap_or(path)
        .to_string_lossy();
    let clean: String = rel
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("pac.{clean}.{role}")
}

/// Build validated `pkexec` argv for applying a `.pacnew` file atomically over its live config.
pub fn build_apply_pacnew_polkit_args(
    etc_root: &Path,
    pac_path: &Path,
) -> Result<Vec<String>, SystemOpsError> {
    let (valid_pac, live_path) =
        validate_etc_pac_path(etc_root, pac_path, Some(PacFileKind::Pacnew))?;
    if is_sensitive_etc_path(&valid_pac) || is_sensitive_etc_path(&live_path) {
        return Err(SystemOpsError::PermissionDenied(format!(
            "refusing automated overwrite of critical authentication/credential file: {}",
            live_path.display()
        )));
    }
    if let Ok(live_meta) = fs::symlink_metadata(&live_path)
        && live_meta.file_type().is_symlink()
    {
        return Err(SystemOpsError::PermissionDenied(format!(
            "refusing automated overwrite of symlink target: {}",
            live_path.display()
        )));
    }

    Ok(vec![
        "/usr/bin/sh".to_string(),
        "-euc".to_string(),
        APPLY_PACNEW_PKEXEC_SCRIPT.to_string(),
        "niridesk-pacnew-apply".to_string(),
        valid_pac.to_string_lossy().into_owned(),
        live_path.to_string_lossy().into_owned(),
    ])
}

/// Build validated `pkexec` argv for removing an obsolete `.pacnew`/`.pacsave` file (no shell).
pub fn build_remove_pac_polkit_args(
    etc_root: &Path,
    pac_path: &Path,
) -> Result<Vec<String>, SystemOpsError> {
    let (valid_pac, _) = validate_etc_pac_path(etc_root, pac_path, None)?;
    Ok(vec![
        "rm".to_string(),
        "-f".to_string(),
        "--".to_string(),
        valid_pac.to_string_lossy().into_owned(),
    ])
}

/// Validate `.pacnew` application, back up both live config (if present) and `.pacnew` to
/// `backups_root`, and return `(backup_metas, pkexec_args)`.
pub fn prepare_pacnew_apply_in(
    etc_root: &Path,
    backups_root: &Path,
    pac_path: &Path,
) -> Result<(Vec<ConfigBackupMeta>, Vec<String>), SystemOpsError> {
    let args = build_apply_pacnew_polkit_args(etc_root, pac_path)?;
    let (valid_pac, live_path) =
        validate_etc_pac_path(etc_root, pac_path, Some(PacFileKind::Pacnew))?;

    let pac_bytes =
        crate::fs_safe::read_bytes_bounded_strict(&valid_pac, MAX_PAC_FILE_BYTES, true).map_err(
            |e| {
                if e.kind() == ErrorKind::PermissionDenied {
                    SystemOpsError::PermissionDenied(format!(
                        "root read privileges required to back up {} before applying",
                        valid_pac.display()
                    ))
                } else {
                    SystemOpsError::Io(e)
                }
            },
        )?;

    let live_bytes_opt =
        match crate::fs_safe::read_bytes_bounded_strict(&live_path, MAX_PAC_FILE_BYTES, true) {
            Ok(bytes) => Some(bytes),
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Err(e) if e.kind() == ErrorKind::PermissionDenied => {
                return Err(SystemOpsError::PermissionDenied(format!(
                    "root read privileges required to back up {} before overwriting",
                    live_path.display()
                )));
            }
            Err(e) => return Err(SystemOpsError::Io(e)),
        };

    let mut backups = Vec::with_capacity(2);
    if let Some(live_bytes) = live_bytes_opt {
        let live_spec = sanitize_pac_backup_spec_id(etc_root, &live_path, "live");
        backups.push(create_config_backup_bytes(
            backups_root,
            &live_spec,
            &live_bytes,
        )?);
    }
    let pac_spec = sanitize_pac_backup_spec_id(etc_root, &valid_pac, "pacnew");
    backups.push(create_config_backup_bytes(
        backups_root,
        &pac_spec,
        &pac_bytes,
    )?);

    Ok((backups, args))
}

/// Validate `.pacnew`/`.pacsave` removal, back up its bytes to `backups_root`, and return
/// `(backup_meta, pkexec_args)`.
pub fn prepare_pac_remove_in(
    etc_root: &Path,
    backups_root: &Path,
    pac_path: &Path,
) -> Result<(ConfigBackupMeta, Vec<String>), SystemOpsError> {
    let args = build_remove_pac_polkit_args(etc_root, pac_path)?;
    let (valid_pac, live_path) = validate_etc_pac_path(etc_root, pac_path, None)?;

    let pac_bytes =
        crate::fs_safe::read_bytes_bounded_strict(&valid_pac, MAX_PAC_FILE_BYTES, true).map_err(
            |e| {
                if e.kind() == ErrorKind::PermissionDenied {
                    SystemOpsError::PermissionDenied(format!(
                        "root read privileges required to back up {} before removal",
                        valid_pac.display()
                    ))
                } else {
                    SystemOpsError::Io(e)
                }
            },
        )?;

    let role = if valid_pac
        .file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|n| n.ends_with(".pacsave"))
    {
        "pacsave"
    } else {
        "pacnew"
    };
    let spec = sanitize_pac_backup_spec_id(etc_root, &live_path, role);
    let meta = create_config_backup_bytes(backups_root, &spec, &pac_bytes)?;
    Ok((meta, args))
}

/// Back up both the live `/etc` config and `.pacnew` to `$XDG_STATE_HOME/niridesk/config-backups/`
/// and atomically apply `.pacnew` over the live config via Polkit `pkexec`.
pub async fn apply_pacnew_via_polkit(
    pac_path: &Path,
) -> Result<Vec<ConfigBackupMeta>, SystemOpsError> {
    if !ensure_command_available("mv") || !ensure_command_available("chmod") {
        return Err(SystemOpsError::CommandFailed(
            "required system file tools (mv/chmod) are unavailable".into(),
        ));
    }
    let pac_owned = pac_path.to_path_buf();
    let (backups, args) = tokio::task::spawn_blocking(move || {
        let backups_root = state_root_dir().join("config-backups");
        prepare_pacnew_apply_in(Path::new(ETC_ROOT_PATH), &backups_root, &pac_owned)
    })
    .await
    .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))??;

    run_pkexec_args(&args).await?;
    Ok(backups)
}

/// Back up an obsolete `.pacnew`/`.pacsave` file under `/etc` to
/// `$XDG_STATE_HOME/niridesk/config-backups/` and remove it via Polkit `pkexec`.
pub async fn remove_pac_file_via_polkit(
    pac_path: &Path,
) -> Result<ConfigBackupMeta, SystemOpsError> {
    if !ensure_command_available("rm") {
        return Err(SystemOpsError::CommandFailed("rm is unavailable".into()));
    }
    let pac_owned = pac_path.to_path_buf();
    let (meta, args) = tokio::task::spawn_blocking(move || {
        let backups_root = state_root_dir().join("config-backups");
        prepare_pac_remove_in(Path::new(ETC_ROOT_PATH), &backups_root, &pac_owned)
    })
    .await
    .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))??;

    run_pkexec_args(&args).await?;
    Ok(meta)
}
