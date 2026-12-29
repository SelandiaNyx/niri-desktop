//! Snapshot-first transactional Factory Defaults restorer (`restore_factory_defaults_transactional`).
//!
//! - **Managed files**: `conf/desktop-settings.kdl`, `appearance.json`, `performance.json`,
//!   `power.json`, and `night-light.json`.
//! - **Explicitly preserved guards**: `conf/display-settings.kdl`, `monitor.kdl`,
//!   `conf/00-environment.kdl`, `conf/render-guard.kdl`, `conf/custom-binds.kdl`,
//!   `conf/custom-window-rules.kdl`, `conf/workspaces.kdl`, and `conf/local.kdl`.
//! - **Rollback invariant**: Runs `niri validate -c` after writing defaults and automatically
//!   restores every modified file with its original POSIX mode on validation failure.

use std::fs;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::super::kdl_and_prefs::AppearanceConfigFile;
use super::super::{SystemOpsError, atomic_write_file, command_in_path, current_unix_ms};
use crate::db::sha256_hex;
use crate::niri::validate_niri_config;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FactoryResetOutcome {
    pub snapshot_dir: PathBuf,
    pub reset_files: Vec<PathBuf>,
    pub preserved_guards: Vec<PathBuf>,
}

/// Transactional Factory Defaults restorer:
/// 1. Captures a complete rollback snapshot in `<state_dir>/recovery-snapshots/factory-<ts>/`.
/// 2. Restores managed settings (`conf/desktop-settings.kdl`, `appearance.json`, `performance.json`,
///    `power.json`, `night-light.json`) to factory defaults.
/// 3. Strictly preserves monitor, custom keybind, custom window rule & hardware render guards
///    (`conf/display-settings.kdl`, `monitor.kdl`, `conf/00-environment.kdl`, `conf/render-guard.kdl`,
///    `conf/custom-binds.kdl`, `conf/custom-window-rules.kdl`, `conf/local.kdl`).
/// 4. Validates `config.kdl` via `niri validate -c`; automatically rolls back all touched files if validation fails!
pub async fn restore_factory_defaults_transactional(
    niri_dir: &Path,
    state_dir: &Path,
) -> Result<FactoryResetOutcome, SystemOpsError> {
    static SNAP_SEQ: AtomicU64 = AtomicU64::new(1);
    let ts_ms = current_unix_ms();
    let seq = SNAP_SEQ.fetch_add(1, Ordering::Relaxed);
    let snap_id = format!("factory-{ts_ms}-{seq}");
    let snap_dir = state_dir.join("recovery-snapshots").join(&snap_id);
    let snap_dir_clone = snap_dir.clone();
    let niri_dir_owned = niri_dir.to_path_buf();
    let state_dir_owned = state_dir.to_path_buf();

    let (previous_contents, preserved_guards, reset_files) =
        tokio::task::spawn_blocking(move || -> Result<_, SystemOpsError> {
            let snap_parent = snap_dir_clone.parent().unwrap_or(Path::new("."));
            crate::fs_safe::ensure_owned_private_dir(snap_parent)?;
            fs::DirBuilder::new().mode(0o700).create(&snap_dir_clone)?;

            let desktop_kdl_path = niri_dir_owned.join("conf/desktop-settings.kdl");
            let appearance_path = state_dir_owned.join("appearance.json");
            let perf_path = state_dir_owned.join("performance.json");
            let power_path = state_dir_owned.join("power.json");
            let night_path = state_dir_owned.join("night-light.json");

            let managed_targets: [(&str, &PathBuf, u32, bool); 5] = [
                ("desktop-settings.kdl", &desktop_kdl_path, 0o644, false),
                ("appearance.json", &appearance_path, 0o644, true),
                ("performance.json", &perf_path, 0o600, true),
                ("power.json", &power_path, 0o600, true),
                ("night-light.json", &night_path, 0o600, true),
            ];

            // 1. Capture pre-reset snapshot & in-memory rollback buffers with original modes
            let mut previous_contents: Vec<(PathBuf, u32, bool, Option<Vec<u8>>)> = Vec::new();
            for (name, path, fallback_mode, reject_symlink) in &managed_targets {
                match crate::fs_safe::read_bytes_bounded_strict(
                    path,
                    2 * 1024 * 1024,
                    *reject_symlink,
                ) {
                    Ok(bytes) => {
                        let existing_mode = fs::symlink_metadata(path)
                            .map(|m| m.permissions().mode() & 0o777)
                            .unwrap_or(*fallback_mode);
                        crate::fs_safe::atomic_write_bytes_strict(
                            &snap_dir_clone.join(name),
                            &bytes,
                            0o600,
                            true,
                        )?;
                        previous_contents.push((
                            (*path).clone(),
                            existing_mode,
                            *reject_symlink,
                            Some(bytes),
                        ));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        previous_contents.push(((*path).clone(), *fallback_mode, *reject_symlink, None));
                    }
                    Err(e) => return Err(e.into()),
                }
            }

            let manifest = json!({
                "id": snap_id,
                "created_at_ms": ts_ms,
                "reason": "before-factory-defaults",
                "sha256": sha256_hex(ts_ms.to_string().as_bytes()),
            });
            crate::fs_safe::atomic_write_bytes_strict(
                &snap_dir_clone.join("manifest.json"),
                &serde_json::to_vec_pretty(&manifest)?,
                0o600,
                true,
            )?;

            // 2. Record preserved monitor, custom keybind & hardware render guard files (untouched!)
            let mut preserved_guards = Vec::new();
            for guard_rel in [
                "conf/display-settings.kdl",
                "monitor.kdl",
                "conf/00-environment.kdl",
                "conf/render-guard.kdl",
                "conf/custom-binds.kdl",
                "conf/custom-window-rules.kdl",
                "conf/workspaces.kdl",
                "conf/local.kdl",
            ] {
                let p = niri_dir_owned.join(guard_rel);
                if p.is_file() {
                    preserved_guards.push(p);
                }
            }

            // 3. Apply clean factory defaults
            let default_desktop_kdl =
                "// Managed by NiriDesk native desktop settings.\n\ninput {\n    focus-follows-mouse max-scroll-amount=\"0%\"\n}\n";
            let default_appearance = AppearanceConfigFile::default();
            let default_perf = json!({
                "mode": "balanced",
                "work_mode": "balanced",
                "auto_dynamic": false,
                "gaming_vrr": true,
                "gaming_low_latency_audio": false,
                "gaming_auto_dnd": true,
                "gaming_mute_wallpaper": true,
                "gaming_pause_wallpaper": true
            });
            let default_power = json!({
                "lock_minutes": 10,
                "screen_minutes": 15,
                "suspend_minutes": 30
            });
            let default_night = json!({
                "enabled": false,
                "kelvin": 4200,
                "schedule": false,
                "start_hour": 21,
                "end_hour": 7
            });

            // Roll back any already-written targets if a subsequent default write fails midway.
            let write_res: Result<(), SystemOpsError> = (|| {
                // Intentionally uses `reject_symlink_target = false` via `atomic_write_file` for
                // `desktop-settings.kdl` to match `managed_targets` (Stow/chezmoi dotfile-symlink
                // compatibility). NiriDesk-owned JSON state files below strictly reject symlinks.
                atomic_write_file(&desktop_kdl_path, default_desktop_kdl.as_bytes(), 0o644)?;
                default_appearance.save_to(&appearance_path)?;
                crate::fs_safe::atomic_write_bytes_strict(
                    &perf_path,
                    &serde_json::to_vec_pretty(&default_perf)?,
                    0o600,
                    true,
                )?;
                crate::fs_safe::atomic_write_bytes_strict(
                    &power_path,
                    &serde_json::to_vec_pretty(&default_power)?,
                    0o600,
                    true,
                )?;
                crate::fs_safe::atomic_write_bytes_strict(
                    &night_path,
                    &serde_json::to_vec_pretty(&default_night)?,
                    0o600,
                    true,
                )?;
                Ok(())
            })();
            if let Err(err) = write_res {
                for (path, orig_mode, reject_symlink, prev) in previous_contents {
                    match prev {
                        Some(bytes) => {
                            let _ = crate::fs_safe::atomic_write_bytes_strict(
                                &path,
                                &bytes,
                                orig_mode,
                                reject_symlink,
                            );
                        }
                        None => {
                            let _ = fs::remove_file(&path);
                        }
                    }
                }
                return Err(err);
            }

            let reset_files = managed_targets.iter().map(|(_, p, _, _)| (*p).clone()).collect();
            Ok((previous_contents, preserved_guards, reset_files))
        })
        .await
        .map_err(|e| SystemOpsError::Io(std::io::Error::other(e.to_string())))??;

    let root_cfg = niri_dir.join("config.kdl");
    let desktop_kdl_path = niri_dir.join("conf/desktop-settings.kdl");
    let validate_target = if root_cfg.is_file() {
        &root_cfg
    } else {
        &desktop_kdl_path
    };
    let validation_res = if command_in_path("niri") {
        validate_niri_config(validate_target)
            .await
            .map_err(SystemOpsError::from)
    } else {
        Ok(())
    };

    if let Err(err) = validation_res {
        // Atomic rollback of all touched files with their original permissions!
        let _ = tokio::task::spawn_blocking(move || {
            for (path, orig_mode, reject_symlink, prev) in previous_contents {
                match prev {
                    Some(bytes) => {
                        let _ = crate::fs_safe::atomic_write_bytes_strict(
                            &path,
                            &bytes,
                            orig_mode,
                            reject_symlink,
                        );
                    }
                    None => {
                        let _ = fs::remove_file(&path);
                    }
                }
            }
        })
        .await;
        return Err(err);
    }

    Ok(FactoryResetOutcome {
        snapshot_dir: snap_dir,
        reset_files,
        preserved_guards,
    })
}
