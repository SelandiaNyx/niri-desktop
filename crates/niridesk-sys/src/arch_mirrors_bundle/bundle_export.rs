//! Portable `.tar.gz` migration bundle allowlist, manifest types, symlink checks, and exporter.
//!
//! Safety invariant: excludes machine-local hardware KDL (`monitor.kdl`, `display-settings.kdl`,
//! `render-guard.kdl`, `local.kdl`), secrets, SQLite DBs, and `/etc`.

use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::db::{sha256_hex, state_root_dir};
use crate::niri::default_niri_config_path;
use crate::system_ops::{
    SystemOpsError, atomic_write_file, create_unique_stage_dir, current_unix_ms,
    ensure_command_available,
};
use super::user_env_dropin::default_xdg_config_dir;
use super::{
    BUNDLE_FORMAT_VERSION, BUNDLE_MANIFEST_FILENAME, MAX_BUNDLE_SINGLE_FILE_BYTES,
    MAX_BUNDLE_TOTAL_UNCOMPRESSED_BYTES, MAX_TAR_OUTPUT_BYTES, TAR_OP_TIMEOUT,
    USER_ENV_DROPIN_REL_PATH, safe_tar_path_arg,
};

// ============================================================================
// 3. Portable Machine Migration Bundle (`.tar.gz` Export, Preview & Import)
// ============================================================================

/// Category of a portable user-level file inside a NiriDesk migration bundle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PortableFileCategory {
    NiriConfig,
    DesktopConfig,
    NiriDeskState,
}

/// Explicit filesystem roots used to export and restore portable user configs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortableBundleRoots {
    pub niri_dir: PathBuf,
    pub xdg_config_dir: PathBuf,
    pub state_dir: PathBuf,
    pub backups_root: PathBuf,
}

impl PortableBundleRoots {
    pub fn from_default_paths() -> Self {
        let niri_cfg = default_niri_config_path();
        let niri_dir = niri_cfg
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        let xdg_config_dir = default_xdg_config_dir();
        let state_dir = state_root_dir();
        let backups_root = state_dir.join("config-backups");
        Self {
            niri_dir,
            xdg_config_dir,
            state_dir,
            backups_root,
        }
    }

    pub(super) fn resolve_target_path(&self, archive_path: &str) -> Option<(PathBuf, u32)> {
        if let Some(rel) = archive_path.strip_prefix("niri/") {
            Some((self.niri_dir.join(rel), 0o644))
        } else if let Some(rel) = archive_path.strip_prefix("config/") {
            let mode = if rel == USER_ENV_DROPIN_REL_PATH {
                0o600
            } else {
                0o644
            };
            Some((self.xdg_config_dir.join(rel), mode))
        } else {
            archive_path
                .strip_prefix("state/")
                .map(|rel| (self.state_dir.join(rel), 0o600))
        }
    }
}

/// Explicit allowlist of portable user-level NiriDesk configs.
///
/// Machine-specific hardware/display configs (`monitor.kdl`, `display-settings.kdl`,
/// `render-guard.kdl`, `local.kdl`), secrets/history (`shell.db`, `state.db`, `ai-workspace.json`,
/// `steam-community-session.json`, `60-niridesk-proxy.conf`), and `/etc` host files are
/// **strictly excluded** by omission here.
pub const PORTABLE_BUNDLE_ALLOWLIST: &[(&str, PortableFileCategory)] = &[
    // Niri portable modules
    ("niri/config.kdl", PortableFileCategory::NiriConfig),
    ("niri/conf/00-environment.kdl", PortableFileCategory::NiriConfig),
    ("niri/conf/01-startup.kdl", PortableFileCategory::NiriConfig),
    ("niri/conf/animations.kdl", PortableFileCategory::NiriConfig),
    ("niri/conf/appearance.kdl", PortableFileCategory::NiriConfig),
    ("niri/conf/binds.kdl", PortableFileCategory::NiriConfig),
    ("niri/conf/binds/apps.kdl", PortableFileCategory::NiriConfig),
    ("niri/conf/binds/media-system.kdl", PortableFileCategory::NiriConfig),
    ("niri/conf/binds/windows.kdl", PortableFileCategory::NiriConfig),
    ("niri/conf/binds/workspaces.kdl", PortableFileCategory::NiriConfig),
    ("niri/conf/custom-binds.kdl", PortableFileCategory::NiriConfig),
    ("niri/conf/custom-window-rules.kdl", PortableFileCategory::NiriConfig),
    ("niri/conf/desktop-settings.kdl", PortableFileCategory::NiriConfig),
    ("niri/conf/input.kdl", PortableFileCategory::NiriConfig),
    ("niri/conf/language.kdl", PortableFileCategory::NiriConfig),
    ("niri/conf/layer-rules.kdl", PortableFileCategory::NiriConfig),
    ("niri/conf/layout.kdl", PortableFileCategory::NiriConfig),
    ("niri/conf/window-rules-games.kdl", PortableFileCategory::NiriConfig),
    ("niri/conf/windows.kdl", PortableFileCategory::NiriConfig),
    ("niri/conf/workspaces.kdl", PortableFileCategory::NiriConfig),
    ("niri/theme/theme.kdl", PortableFileCategory::NiriConfig),
    ("niri/theme/alacritty.toml", PortableFileCategory::NiriConfig),
    // Portable user XDG configs
    ("config/environment.d/61-niridesk-user-env.conf", PortableFileCategory::DesktopConfig),
    ("config/alacritty/alacritty.toml", PortableFileCategory::DesktopConfig),
    ("config/gtk-3.0/settings.ini", PortableFileCategory::DesktopConfig),
    ("config/gtk-4.0/settings.ini", PortableFileCategory::DesktopConfig),
    ("config/qt6ct/qt6ct.conf", PortableFileCategory::DesktopConfig),
    ("config/yazi/yazi.toml", PortableFileCategory::DesktopConfig),
    ("config/zed/settings.json", PortableFileCategory::DesktopConfig),
    ("config/mpv/mpv.conf", PortableFileCategory::DesktopConfig),
    ("config/fcitx5/config", PortableFileCategory::DesktopConfig),
    ("config/fcitx5/profile", PortableFileCategory::DesktopConfig),
    ("config/xdg-desktop-portal/niri-portals.conf", PortableFileCategory::DesktopConfig),
    (
        "config/pipewire/pipewire.conf.d/52-niridesk-echo-cancel.conf",
        PortableFileCategory::DesktopConfig,
    ),
    (
        "config/pipewire/pipewire-pulse.conf.d/51-niridesk-wine-audio.conf",
        PortableFileCategory::DesktopConfig,
    ),
    // Portable user-level NiriDesk JSON state (zero secrets, zero SQLite DB)
    ("state/appearance.json", PortableFileCategory::NiriDeskState),
    ("state/language.json", PortableFileCategory::NiriDeskState),
    ("state/performance.json", PortableFileCategory::NiriDeskState),
    ("state/power.json", PortableFileCategory::NiriDeskState),
    ("state/night-light.json", PortableFileCategory::NiriDeskState),
    ("state/notification_rules.json", PortableFileCategory::NiriDeskState),
    ("state/gpu_app_prefs.json", PortableFileCategory::NiriDeskState),
    ("state/app_launch_profiles.json", PortableFileCategory::NiriDeskState),
];

/// Return the [`PortableFileCategory`] if `rel_path` is strictly in [`PORTABLE_BUNDLE_ALLOWLIST`].
pub fn is_portable_bundle_allowlisted(rel_path: &str) -> Option<PortableFileCategory> {
    PORTABLE_BUNDLE_ALLOWLIST
        .iter()
        .find(|&&(p, _)| p == rel_path)
        .map(|&(_, cat)| cat)
}

pub(super) fn is_allowlisted_parent_dir(dir_rel: &str) -> bool {
    let trimmed = dir_rel.trim_end_matches('/');
    if trimmed.is_empty() {
        return false;
    }
    let prefix = format!("{trimmed}/");
    PORTABLE_BUNDLE_ALLOWLIST
        .iter()
        .any(|&(p, _)| p.starts_with(&prefix))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortableBundleFileMeta {
    pub archive_path: String,
    pub category: PortableFileCategory,
    pub byte_len: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortableBundleManifest {
    pub format_version: u32,
    pub created_at_ms: u64,
    pub niridesk_version: String,
    pub files: Vec<PortableBundleFileMeta>,
    pub excluded_note: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortableBundleExportOutcome {
    pub archive_path: PathBuf,
    pub manifest: PortableBundleManifest,
    pub archive_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortableBundlePreviewEntry {
    pub archive_path: String,
    pub category: Option<PortableFileCategory>,
    pub byte_len: u64,
    pub is_manifest: bool,
    pub existing_target_will_overwrite: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortableBundlePreview {
    pub archive_path: PathBuf,
    pub manifest: Option<PortableBundleManifest>,
    pub archive_entries: Vec<PortableBundlePreviewEntry>,
    pub total_uncompressed_bytes: u64,
    pub has_niri_kdl: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortableBundleImportOutcome {
    pub imported_files: Vec<String>,
    pub backup_count: usize,
    pub kdl_validated: bool,
}

fn unix_secs_to_yyyymmdd(secs: u64) -> String {
    // Howard Hinnant's civil-from-days algorithm in pure integer arithmetic (UTC date).
    let z = (secs / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    format!("{year:04}{m:02}{d:02}")
}

/// Resolve a safe default `.tar.gz` bundle export path (`~/Documents/niridesk-portable-bundle-<date>.tar.gz`).
pub fn default_bundle_export_path() -> PathBuf {
    let dir = env::var_os("XDG_DOCUMENTS_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .or_else(|| {
            crate::fs_safe::resolve_home_dir_trusted()
                .ok()
                .map(|h| h.join("Documents"))
                .filter(|p| p.is_dir())
        })
        .or_else(|| crate::fs_safe::resolve_home_dir_trusted().ok().filter(|p| p.is_dir()))
        .unwrap_or_else(|| {
            crate::fs_safe::resolve_xdg_dir_private_fallback("XDG_STATE_HOME", ".local/state", "bundles")
        });

    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let stamp = unix_secs_to_yyyymmdd(secs);
    dir.join(format!("niridesk-portable-bundle-{stamp}.tar.gz"))
}

pub(super) fn ensure_no_symlink_components_under(root: &Path, target: &Path) -> Result<(), SystemOpsError> {
    let rel = target.strip_prefix(root).map_err(|_| {
        SystemOpsError::PermissionDenied("target path escaped portable bundle root".into())
    })?;
    let mut cur = root.to_path_buf();
    for comp in rel.components() {
        let Component::Normal(seg) = comp else {
            return Err(SystemOpsError::PermissionDenied(
                "invalid path component in target path".into(),
            ));
        };
        cur.push(seg);
        if let Ok(meta) = fs::symlink_metadata(&cur)
            && meta.file_type().is_symlink()
        {
            return Err(SystemOpsError::PermissionDenied(format!(
                "refusing to traverse or overwrite symlinked target path: {}",
                cur.display()
            )));
        }
    }
    Ok(())
}

/// Export all existing allowlisted portable configs into `dest_archive` (`.tar.gz`).
pub async fn export_portable_bundle(
    dest_archive: &Path,
) -> Result<PortableBundleExportOutcome, SystemOpsError> {
    let roots = PortableBundleRoots::from_default_paths();
    export_portable_bundle_from(&roots, dest_archive).await
}

/// Testable portable migration bundle exporter operating on explicit [`PortableBundleRoots`].
pub async fn export_portable_bundle_from(
    roots: &PortableBundleRoots,
    dest_archive: &Path,
) -> Result<PortableBundleExportOutcome, SystemOpsError> {
    if !ensure_command_available("tar") {
        return Err(SystemOpsError::CommandFailed(
            "tar command is unavailable".into(),
        ));
    }
    if dest_archive.as_os_str().is_empty()
        || dest_archive
            .components()
            .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(SystemOpsError::Validation(
            "invalid destination bundle path".into(),
        ));
    }
    if let Ok(meta) = fs::symlink_metadata(dest_archive)
        && meta.file_type().is_symlink()
    {
        return Err(SystemOpsError::PermissionDenied(format!(
            "refusing to overwrite symlinked bundle target: {}",
            dest_archive.display()
        )));
    }

    let roots_owned = roots.clone();
    let dest_owned = dest_archive.to_path_buf();

    let (stage_guard, manifest, archive_rel_args, tmp_dest) = tokio::task::spawn_blocking(
        move || -> Result<_, SystemOpsError> {
            let stage = create_unique_stage_dir("niridesk-bundle-export")?;
            let mut file_metas = Vec::new();
            let mut archive_rel_args = Vec::new();
            let mut total_bytes: u64 = 0;

            for &(archive_rel, category) in PORTABLE_BUNDLE_ALLOWLIST {
                let Some((src_path, _mode)) = roots_owned.resolve_target_path(archive_rel) else {
                    continue;
                };
                // Skip missing or symlinked per-file entries cleanly.
                let Ok(meta) = fs::symlink_metadata(&src_path) else {
                    continue;
                };
                if meta.file_type().is_symlink() || !meta.is_file() {
                    continue;
                }
                if meta.len() > MAX_BUNDLE_SINGLE_FILE_BYTES {
                    continue;
                }
                total_bytes = total_bytes.saturating_add(meta.len());
                if total_bytes > MAX_BUNDLE_TOTAL_UNCOMPRESSED_BYTES {
                    break;
                }
                let bytes = fs::read(&src_path)?;
                let staged_dst = stage.0.join(archive_rel);
                atomic_write_file(&staged_dst, &bytes, 0o600)?;

                file_metas.push(PortableBundleFileMeta {
                    archive_path: archive_rel.to_string(),
                    category,
                    byte_len: bytes.len() as u64,
                    sha256: sha256_hex(&bytes),
                });
                archive_rel_args.push(archive_rel.to_string());
            }

            if file_metas.is_empty() {
                return Err(SystemOpsError::Validation(
                    "no portable NiriDesk configuration files found to export".into(),
                ));
            }

            let manifest = PortableBundleManifest {
                format_version: BUNDLE_FORMAT_VERSION,
                created_at_ms: current_unix_ms(),
                niridesk_version: env!("CARGO_PKG_VERSION").to_string(),
                files: file_metas,
                excluded_note: "Excluded machine-specific monitor.kdl, display-settings.kdl, render-guard.kdl, local.kdl, 60-niridesk-proxy.conf, shell.db/AI secrets, and /etc host files.".into(),
            };
            let manifest_bytes = serde_json::to_vec_pretty(&manifest)?;
            atomic_write_file(&stage.0.join(BUNDLE_MANIFEST_FILENAME), &manifest_bytes, 0o600)?;
            archive_rel_args.insert(0, BUNDLE_MANIFEST_FILENAME.to_string());

            let parent = dest_owned
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."));
            fs::create_dir_all(parent)?;
            let canon_parent = fs::canonicalize(parent)?;
            static BUNDLE_TMP_SEQ: AtomicU64 = AtomicU64::new(1);
            let seq = BUNDLE_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let base_name = dest_owned
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("bundle.tar.gz");
            let tmp_dest = canon_parent.join(format!(
                ".{base_name}.niridesk-tmp-{}-{seq}",
                std::process::id()
            ));
            let _ = safe_tar_path_arg(&tmp_dest)?;

            Ok((stage, manifest, archive_rel_args, tmp_dest))
        },
    )
    .await
    .map_err(|e| SystemOpsError::Io(std::io::Error::other(e.to_string())))??;

    let tmp_dest_arg = safe_tar_path_arg(&tmp_dest)?;
    let stage_dir_arg = safe_tar_path_arg(&stage_guard.0)?;
    let mut cmd = Command::new("tar");
    cmd.arg("--numeric-owner")
        .arg("-czf")
        .arg(&tmp_dest_arg)
        .arg("-C")
        .arg(&stage_dir_arg)
        .arg("--");
    for rel in &archive_rel_args {
        if rel.starts_with('-') {
            let _ = fs::remove_file(&tmp_dest);
            return Err(SystemOpsError::Validation(format!(
                "unsafe relative archive member rejected for tar: {rel}"
            )));
        }
        cmd.arg(rel);
    }
    cmd.env("LC_ALL", "C");

    let tar_res = crate::polkit::run_command_output_bounded_async(
        cmd,
        TAR_OP_TIMEOUT,
        MAX_TAR_OUTPUT_BYTES,
        "creating portable bundle archive",
    )
    .await;
    drop(stage_guard);

    let out = match tar_res {
        Ok(o) => o,
        Err(err) => {
            let _ = fs::remove_file(&tmp_dest);
            return Err(SystemOpsError::CommandFailed(err.to_string()));
        }
    };

    if !out.status.success() {
        let _ = fs::remove_file(&tmp_dest);
        let err_txt = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(SystemOpsError::CommandFailed(if err_txt.is_empty() {
            "tar archive creation failed".into()
        } else {
            err_txt
        }));
    }

    let archive_bytes = fs::metadata(&tmp_dest).map(|m| m.len()).unwrap_or(0);
    let _ = fs::set_permissions(&tmp_dest, fs::Permissions::from_mode(0o600));
    if let Err(e) = fs::rename(&tmp_dest, dest_archive) {
        let _ = fs::remove_file(&tmp_dest);
        return Err(SystemOpsError::Io(e));
    }

    Ok(PortableBundleExportOutcome {
        archive_path: dest_archive.to_path_buf(),
        manifest,
        archive_bytes,
    })
}

