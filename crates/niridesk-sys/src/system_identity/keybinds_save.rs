//! Validated transactional persistence for Studio-managed custom Niri keybinds.
//!
//! Responsibility:
//! - Stage a symlink-free copy of the Niri KDL tree into a unique `0o700` temp directory.
//! - Run `niri validate` (with a 5s timeout) when `niri` is present in `PATH`.
//! - Atomically write `conf/custom-binds.kdl` via `crate::fs_safe::atomic_write_bytes_strict`
//!   and strip any legacy `NIRIDESK-CUSTOM-BINDS` block from `conf/local.kdl` only after
//!   validation succeeds.
//!
//! Does NOT touch: Core keybind files (`conf/binds/*.kdl`), GPU render guard, or non-managed
//! user overrides outside the custom-binds markers.
//! Fault-isolation boundary: Any validation failure drops the staging guard and leaves live
//! files completely unmodified.

use std::env;
use std::fs;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::niri::validate_niri_config;
use crate::system_ops::SystemOpsError;

use super::identity_probe::command_in_path;
use super::keybinds_codec::{
    CUSTOM_BINDS_FILE_HEADER, CUSTOM_BINDS_REL_PATH, CustomKeybindEntry, LEGACY_LOCAL_REL_PATH,
    find_marker_line_span, upsert_custom_keybinds_in_local_kdl,
};

const NIRI_VALIDATE_TIMEOUT: Duration = Duration::from_secs(5);

struct TempStageDir(PathBuf);

impl Drop for TempStageDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn create_unique_stage_dir() -> std::io::Result<TempStageDir> {
    static STAGE_SEQ: AtomicU64 = AtomicU64::new(1);
    let base = env::temp_dir();
    let pid = std::process::id();
    for _ in 0..32 {
        let seq = STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let candidate = base.join(format!("niridesk-custom-binds-stage-{pid}-{nonce}-{seq}"));
        match fs::DirBuilder::new().mode(0o700).create(&candidate) {
            Ok(()) => return Ok(TempStageDir(candidate)),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "exhausted unique stage dir attempts",
    ))
}

fn copy_kdl_tree_nosymlink(src_root: &Path, dst_root: &Path) -> std::io::Result<()> {
    crate::system_ops::copy_kdl_tree(src_root, dst_root)
}

fn atomic_write_file(target: &Path, bytes: &[u8], mode: u32) -> std::io::Result<()> {
    crate::fs_safe::atomic_write_bytes_strict(target, bytes, mode, true)
}

struct ValidatedKeybindPlan {
    write_custom: Option<(String, u32)>,
    strip_legacy_local: Option<(String, u32)>,
    stage_guard: Option<TempStageDir>,
    check_target: PathBuf,
}

fn read_existing_file_and_mode(path: &Path) -> Result<(bool, String, u32), SystemOpsError> {
    match fs::read_to_string(path) {
        Ok(content) => {
            let mode = fs::metadata(path)
                .map(|m| m.permissions().mode() & 0o777)
                .unwrap_or(0o644);
            Ok((true, content, mode))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            Ok((false, String::new(), 0o644))
        }
        Err(err) => Err(SystemOpsError::Io(err)),
    }
}

/// Update `niri_dir/conf/custom-binds.kdl` with `entries`, stage the full KDL tree in a `0o700`
/// temporary directory, run `niri validate` when `niri` is in `PATH`, and atomically write
/// `conf/custom-binds.kdl` ONLY if validation succeeds.
///
/// If `niri_dir/conf/local.kdl` still contains a legacy `// BEGIN NIRIDESK-CUSTOM-BINDS` ..
/// `// END NIRIDESK-CUSTOM-BINDS` block, strips ONLY that block atomically during the same
/// validated transaction while preserving all other lines in `conf/local.kdl`.
pub async fn save_custom_keybinds_validated(
    niri_dir: &Path,
    entries: &[CustomKeybindEntry],
) -> Result<(), SystemOpsError> {
    let niri_dir_owned = niri_dir.to_path_buf();
    let entries_owned = entries.to_vec();
    let target_file = niri_dir_owned.join(CUSTOM_BINDS_REL_PATH);
    let legacy_local_file = niri_dir_owned.join(LEGACY_LOCAL_REL_PATH);

    let plan = tokio::task::spawn_blocking(move || -> Result<ValidatedKeybindPlan, SystemOpsError> {
        let (existed_custom, existing_custom, custom_mode) =
            read_existing_file_and_mode(&target_file)?;

        let base_custom = if !entries_owned.is_empty() && existing_custom.trim().is_empty() {
            CUSTOM_BINDS_FILE_HEADER.to_string()
        } else {
            existing_custom.clone()
        };
        let new_custom = upsert_custom_keybinds_in_local_kdl(&base_custom, &entries_owned)?;

        let write_custom = if (!existed_custom && entries_owned.is_empty() && new_custom.is_empty())
            || (existed_custom && new_custom == existing_custom)
        {
            None
        } else {
            Some((new_custom, custom_mode))
        };

        let (existed_local, existing_local, local_mode) =
            read_existing_file_and_mode(&legacy_local_file)?;
        let strip_legacy_local = if existed_local
            && matches!(find_marker_line_span(&existing_local), Ok(Some(_)))
        {
            let cleaned_local = upsert_custom_keybinds_in_local_kdl(&existing_local, &[])?;
            if cleaned_local != existing_local {
                Some((cleaned_local, local_mode))
            } else {
                None
            }
        } else {
            None
        };

        if write_custom.is_none() && strip_legacy_local.is_none() {
            return Ok(ValidatedKeybindPlan {
                write_custom: None,
                strip_legacy_local: None,
                stage_guard: None,
                check_target: target_file,
            });
        }

        let stage = create_unique_stage_dir()?;
        let stage_root = stage.0.clone();
        copy_kdl_tree_nosymlink(&niri_dir_owned, &stage_root)?;

        let staged_custom = stage_root.join(CUSTOM_BINDS_REL_PATH);
        if let Some((ref content, _)) = write_custom {
            if let Some(parent) = staged_custom.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&staged_custom, content.as_bytes())?;
        }

        let staged_local = stage_root.join(LEGACY_LOCAL_REL_PATH);
        if let Some((ref local_content, _)) = strip_legacy_local {
            if let Some(parent) = staged_local.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&staged_local, local_content.as_bytes())?;
        }

        let staged_root_cfg = stage_root.join("config.kdl");
        let check_target = if staged_root_cfg.is_file() {
            staged_root_cfg
        } else if staged_custom.is_file() {
            staged_custom
        } else {
            staged_local
        };

        Ok(ValidatedKeybindPlan {
            write_custom,
            strip_legacy_local,
            stage_guard: Some(stage),
            check_target,
        })
    })
    .await
    .map_err(|e| SystemOpsError::Io(std::io::Error::other(e.to_string())))??;

    if plan.write_custom.is_none() && plan.strip_legacy_local.is_none() {
        return Ok(());
    }

    if command_in_path("niri") {
        let validation_res = tokio::time::timeout(
            NIRI_VALIDATE_TIMEOUT,
            validate_niri_config(&plan.check_target),
        )
        .await
        .map_err(|_| {
            SystemOpsError::CommandFailed("timed out running niri validate".into())
        })?;
        drop(plan.stage_guard);
        validation_res?;
    } else {
        drop(plan.stage_guard);
    }

    let final_custom = niri_dir.join(CUSTOM_BINDS_REL_PATH);
    let final_local = niri_dir.join(LEGACY_LOCAL_REL_PATH);
    let write_custom = plan.write_custom;
    let strip_legacy_local = plan.strip_legacy_local;
    tokio::task::spawn_blocking(move || -> Result<(), SystemOpsError> {
        if let Some((content, mode)) = write_custom {
            atomic_write_file(&final_custom, content.as_bytes(), mode)?;
        }
        if let Some((local_content, mode)) = strip_legacy_local {
            atomic_write_file(&final_local, local_content.as_bytes(), mode)?;
        }
        Ok(())
    })
    .await
    .map_err(|e| SystemOpsError::Io(std::io::Error::other(e.to_string())))??;

    Ok(())
}
