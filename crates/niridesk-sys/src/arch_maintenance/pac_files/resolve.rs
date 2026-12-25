//! Transactional backup preparation and hardened Polkit `pkexec` resolvers for `.pacnew` /
//! `.pacsave` files under `/etc`.
//!
//! - **What this file owns**: Backup-spec ID sanitization, `pkexec` argv construction for apply
//!   and remove actions, pre-mutation bounded backups (`O_NOFOLLOW | O_NONBLOCK`), and async
//!   `pkexec` runners.
//! - **Explicitly does NOT touch**: Directory scanning (`scanner.rs`) or display-string Bidi
//!   sanitization (`sanitize.rs`); raw filesystem paths are passed unchanged as argv parameters.
//! - **Safety boundaries**: Blocks automated apply against protected `/etc` auth/credential files
//!   (including canonical parent checks), refuses symlinked targets and symlinked parent dirs,
//!   and executes shell-free `rm -f -- <path>` for removal.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::db::state_root_dir;
use crate::system_ops::{
    ConfigBackupMeta, SystemOpsError, create_config_backup_bytes, ensure_command_available,
    run_pkexec_args,
};

use super::validate::{is_protected_pac_path, validate_etc_pac_path};
use super::{APPLY_PACNEW_PKEXEC_SCRIPT, ETC_ROOT_PATH, MAX_PAC_FILE_BYTES, PacFileKind};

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

/// Validate `.pacnew` application invariants once and return `(valid_pac, live_path, pkexec_args)`.
fn validate_and_build_apply_args(
    etc_root: &Path,
    pac_path: &Path,
) -> Result<(PathBuf, PathBuf, Vec<String>), SystemOpsError> {
    let (valid_pac, live_path) =
        validate_etc_pac_path(etc_root, pac_path, Some(PacFileKind::Pacnew))?;

    if is_protected_pac_path(etc_root, &valid_pac) || is_protected_pac_path(etc_root, &live_path) {
        return Err(SystemOpsError::PermissionDenied(format!(
            "refusing automated overwrite of critical authentication/credential file: {}",
            live_path.display()
        )));
    }
    if let Some(parent) = valid_pac.parent() {
        if let Ok(parent_meta) = fs::symlink_metadata(parent)
            && parent_meta.file_type().is_symlink()
        {
            return Err(SystemOpsError::PermissionDenied(format!(
                "refusing automated apply inside symlinked directory: {}",
                parent.display()
            )));
        }
        // Re-check canonicalized parent path in case an ancestor alias targets a protected dir.
        if let Ok(canon_parent) = fs::canonicalize(parent)
            && let Ok(canon_etc) = fs::canonicalize(etc_root)
            && let Some(fname) = live_path.file_name()
            && is_protected_pac_path(&canon_etc, &canon_parent.join(fname))
        {
            return Err(SystemOpsError::PermissionDenied(format!(
                "refusing automated overwrite of critical authentication/credential file: {}",
                live_path.display()
            )));
        }
    }
    if let Ok(live_meta) = fs::symlink_metadata(&live_path)
        && (live_meta.file_type().is_symlink() || !live_meta.is_file())
    {
        return Err(SystemOpsError::PermissionDenied(format!(
            "refusing automated overwrite of non-regular or symlink target: {}",
            live_path.display()
        )));
    }

    let pac_arg = valid_pac
        .to_str()
        .ok_or_else(|| SystemOpsError::Validation("pacnew path must be valid UTF-8".into()))?
        .to_string();
    let live_arg = live_path
        .to_str()
        .ok_or_else(|| SystemOpsError::Validation("live config path must be valid UTF-8".into()))?
        .to_string();
    let args = vec![
        "/usr/bin/sh".to_string(),
        "-euc".to_string(),
        APPLY_PACNEW_PKEXEC_SCRIPT.to_string(),
        "niridesk-pacnew-apply".to_string(),
        pac_arg,
        live_arg,
    ];
    Ok((valid_pac, live_path, args))
}

/// Build validated `pkexec` argv for applying a `.pacnew` file atomically over its live config.
pub fn build_apply_pacnew_polkit_args(
    etc_root: &Path,
    pac_path: &Path,
) -> Result<Vec<String>, SystemOpsError> {
    let (_, _, args) = validate_and_build_apply_args(etc_root, pac_path)?;
    Ok(args)
}

/// Build validated `pkexec` argv for removing an obsolete `.pacnew`/`.pacsave` file (no shell).
pub fn build_remove_pac_polkit_args(
    etc_root: &Path,
    pac_path: &Path,
) -> Result<Vec<String>, SystemOpsError> {
    let (valid_pac, _) = validate_etc_pac_path(etc_root, pac_path, None)?;
    let pac_arg = valid_pac
        .to_str()
        .ok_or_else(|| SystemOpsError::Validation("pacnew/pacsave path must be valid UTF-8".into()))?
        .to_string();
    Ok(vec![
        "rm".to_string(),
        "-f".to_string(),
        "--".to_string(),
        pac_arg,
    ])
}

/// Validate `.pacnew` application, back up both live config (if present) and `.pacnew` to
/// `backups_root`, and return `(backup_metas, pkexec_args)`.
pub fn prepare_pacnew_apply_in(
    etc_root: &Path,
    backups_root: &Path,
    pac_path: &Path,
) -> Result<(Vec<ConfigBackupMeta>, Vec<String>), SystemOpsError> {
    let (valid_pac, live_path, args) = validate_and_build_apply_args(etc_root, pac_path)?;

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
    let (valid_pac, live_path) = validate_etc_pac_path(etc_root, pac_path, None)?;
    let pac_arg = valid_pac
        .to_str()
        .ok_or_else(|| SystemOpsError::Validation("pacnew/pacsave path must be valid UTF-8".into()))?
        .to_string();
    let args = vec![
        "rm".to_string(),
        "-f".to_string(),
        "--".to_string(),
        pac_arg,
    ];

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
    if !ensure_command_available("mv")
        || !ensure_command_available("chmod")
        || !ensure_command_available("chown")
        || !ensure_command_available("dirname")
    {
        return Err(SystemOpsError::CommandFailed(
            "required system file tools (mv/chmod/chown/dirname) are unavailable".into(),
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
