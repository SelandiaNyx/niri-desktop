//! Versioned portable profile metadata and the read-only v1 compatibility
//! registry. Registry membership never implies permission to install a file.
//! V2 archives are created without an extraction tree, in owned directories,
//! by an exclusive, verified 0600 publish. No destination is overwritten.

use super::{
    BUNDLE_FORMAT_VERSION, BUNDLE_MANIFEST_FILENAME, MAX_BUNDLE_ARCHIVE_BYTES, PortableScope,
    bundle_import::export_from, user_env_dropin::default_xdg_config_dir,
};
use crate::{
    db::{sha256_hex, state_root_dir},
    fs_safe::{effective_uid, transaction::Directory},
    niri::default_niri_config_path,
    system_ops::{SystemOpsError, current_unix_ms},
};
use flate2::{Compression, write::GzEncoder};
use serde::{Deserialize, Serialize};
use std::{
    env,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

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
        Self {
            niri_dir,
            xdg_config_dir,
            state_dir,
        }
    }
}
/// Original v1 readable member names. Many of these are now inventory only.
/// No path from this table is used to select a writable destination.
///
/// Machine-specific hardware/display configs (`monitor.kdl`, `display-settings.kdl`,
/// `render-guard.kdl`, `local.kdl`), secrets/history (`shell.db`, `state.db`, `ai-workspace.json`,
/// `steam-community-session.json`, `60-niridesk-proxy.conf`), and `/etc` host files are
/// **strictly excluded** by omission here.
pub const PORTABLE_BUNDLE_ALLOWLIST: &[(&str, PortableFileCategory)] = &[
    // Niri portable modules
    ("niri/config.kdl", PortableFileCategory::NiriConfig),
    (
        "niri/conf/00-environment.kdl",
        PortableFileCategory::NiriConfig,
    ),
    ("niri/conf/01-startup.kdl", PortableFileCategory::NiriConfig),
    ("niri/conf/animations.kdl", PortableFileCategory::NiriConfig),
    ("niri/conf/appearance.kdl", PortableFileCategory::NiriConfig),
    ("niri/conf/binds.kdl", PortableFileCategory::NiriConfig),
    ("niri/conf/binds/apps.kdl", PortableFileCategory::NiriConfig),
    (
        "niri/conf/binds/media-system.kdl",
        PortableFileCategory::NiriConfig,
    ),
    (
        "niri/conf/binds/windows.kdl",
        PortableFileCategory::NiriConfig,
    ),
    (
        "niri/conf/binds/workspaces.kdl",
        PortableFileCategory::NiriConfig,
    ),
    (
        "niri/conf/custom-binds.kdl",
        PortableFileCategory::NiriConfig,
    ),
    (
        "niri/conf/custom-window-rules.kdl",
        PortableFileCategory::NiriConfig,
    ),
    (
        "niri/conf/desktop-settings.kdl",
        PortableFileCategory::NiriConfig,
    ),
    ("niri/conf/input.kdl", PortableFileCategory::NiriConfig),
    ("niri/conf/language.kdl", PortableFileCategory::NiriConfig),
    (
        "niri/conf/layer-rules.kdl",
        PortableFileCategory::NiriConfig,
    ),
    ("niri/conf/layout.kdl", PortableFileCategory::NiriConfig),
    (
        "niri/conf/window-rules-games.kdl",
        PortableFileCategory::NiriConfig,
    ),
    ("niri/conf/windows.kdl", PortableFileCategory::NiriConfig),
    ("niri/conf/workspaces.kdl", PortableFileCategory::NiriConfig),
    ("niri/theme/theme.kdl", PortableFileCategory::NiriConfig),
    (
        "niri/theme/alacritty.toml",
        PortableFileCategory::NiriConfig,
    ),
    // Portable user XDG configs
    (
        "config/environment.d/61-niridesk-user-env.conf",
        PortableFileCategory::DesktopConfig,
    ),
    (
        "config/alacritty/alacritty.toml",
        PortableFileCategory::DesktopConfig,
    ),
    (
        "config/gtk-3.0/settings.ini",
        PortableFileCategory::DesktopConfig,
    ),
    (
        "config/gtk-4.0/settings.ini",
        PortableFileCategory::DesktopConfig,
    ),
    (
        "config/qt6ct/qt6ct.conf",
        PortableFileCategory::DesktopConfig,
    ),
    ("config/yazi/yazi.toml", PortableFileCategory::DesktopConfig),
    (
        "config/zed/settings.json",
        PortableFileCategory::DesktopConfig,
    ),
    ("config/mpv/mpv.conf", PortableFileCategory::DesktopConfig),
    ("config/fcitx5/config", PortableFileCategory::DesktopConfig),
    ("config/fcitx5/profile", PortableFileCategory::DesktopConfig),
    (
        "config/xdg-desktop-portal/niri-portals.conf",
        PortableFileCategory::DesktopConfig,
    ),
    (
        "config/pipewire/pipewire.conf.d/52-niridesk-echo-cancel.conf",
        PortableFileCategory::DesktopConfig,
    ),
    (
        "config/pipewire/pipewire-pulse.conf.d/51-niridesk-wine-audio.conf",
        PortableFileCategory::DesktopConfig,
    ),
    // Legacy JSON names. Arbitrary extension fields remain private.
    ("state/appearance.json", PortableFileCategory::NiriDeskState),
    ("state/language.json", PortableFileCategory::NiriDeskState),
    (
        "state/performance.json",
        PortableFileCategory::NiriDeskState,
    ),
    ("state/power.json", PortableFileCategory::NiriDeskState),
    (
        "state/night-light.json",
        PortableFileCategory::NiriDeskState,
    ),
    (
        "state/notification_rules.json",
        PortableFileCategory::NiriDeskState,
    ),
    (
        "state/gpu_app_prefs.json",
        PortableFileCategory::NiriDeskState,
    ),
    (
        "state/app_launch_profiles.json",
        PortableFileCategory::NiriDeskState,
    ),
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
#[serde(deny_unknown_fields)]
pub struct PortableBundleFileMeta {
    pub archive_path: String,
    pub category: PortableFileCategory,
    pub byte_len: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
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
        .filter(|p| p.is_absolute() && p.is_dir())
        .or_else(|| {
            crate::fs_safe::resolve_home_dir_trusted()
                .ok()
                .map(|h| h.join("Documents"))
                .filter(|p| p.is_dir())
        })
        .or_else(|| {
            crate::fs_safe::resolve_home_dir_trusted()
                .ok()
                .filter(|p| p.is_dir())
        })
        .unwrap_or_else(|| {
            crate::fs_safe::resolve_xdg_dir_private_fallback(
                "XDG_STATE_HOME",
                ".local/state",
                "bundles",
            )
        });

    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let stamp = unix_secs_to_yyyymmdd(secs);
    dir.join(format!("niridesk-portable-bundle-{stamp}-{secs}.tar.gz"))
}

pub(super) struct Destination {
    path: PathBuf,
    id: (u64, u64),
}

impl Destination {
    pub(super) fn new(path: &Path) -> io::Result<Self> {
        let name = path.file_name().ok_or(ErrorKind::InvalidInput)?;
        let text = name.to_str().ok_or(ErrorKind::InvalidInput)?;
        let lower = text.to_ascii_lowercase();
        if text.starts_with(['.', '-'])
            || text
                .chars()
                .any(|ch| ch.is_control() || crate::text_sanitize::is_bidi_or_invisible_format(ch))
            || !(lower.ends_with(".tar.gz") || lower.ends_with(".tgz"))
        {
            return Err(ErrorKind::InvalidInput.into());
        }
        let dir = Directory::open(
            path.parent().ok_or(ErrorKind::InvalidInput)?,
            effective_uid(),
        )?;
        if dir.read(name, 0)?.is_some() {
            return Err(ErrorKind::AlreadyExists.into());
        }
        Ok(Self {
            path: path.to_owned(),
            id: dir.identity()?,
        })
    }

    pub(super) fn publish(
        &self,
        profiles: &[(PortableScope, Vec<u8>)],
        verify: impl Fn() -> io::Result<()>,
    ) -> io::Result<PortableBundleExportOutcome> {
        if profiles.is_empty() {
            return Err(ErrorKind::InvalidInput.into());
        }
        let manifest=PortableBundleManifest {
            format_version:BUNDLE_FORMAT_VERSION,
            created_at_ms:current_unix_ms(),
            niridesk_version:env!("CARGO_PKG_VERSION").into(),
            files:profiles.iter().map(|(scope,bytes)|PortableBundleFileMeta{
                archive_path:scope.archive().to_owned(), category:scope.category(),
                byte_len:bytes.len() as u64,sha256:sha256_hex(bytes),
            }).collect(),
            excluded_note:"Typed preferences and matching declarative values only. No commands, hardware IDs, location, account data, app lists or unknown keys.".into(),
        };
        let mut builder = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::default()));
        let mut append = |name: &str, data: &[u8]| -> io::Result<()> {
            let mut header = tar::Header::new_ustar();
            header.set_size(data.len() as u64);
            header.set_mode(0o600);
            header.set_uid(0);
            header.set_gid(0);
            header.set_mtime(0);
            header.set_cksum();
            builder.append_data(&mut header, name, data)
        };
        append(BUNDLE_MANIFEST_FILENAME, &serde_json::to_vec(&manifest)?)?;
        for (scope, bytes) in profiles {
            append(scope.archive(), bytes)?;
        }
        let data = builder.into_inner()?.finish()?;
        if data.len() as u64 > MAX_BUNDLE_ARCHIVE_BYTES {
            return Err(ErrorKind::FileTooLarge.into());
        }
        let dir = Directory::open(
            self.path.parent().ok_or(ErrorKind::InvalidInput)?,
            effective_uid(),
        )?;
        if dir.identity()? != self.id {
            return Err(ErrorKind::AlreadyExists.into());
        }
        let name = self.path.file_name().ok_or(ErrorKind::InvalidInput)?;
        let lock = dir.lock()?;
        verify()?;
        let installed = lock.replace(
            name,
            MAX_BUNDLE_ARCHIVE_BYTES as usize,
            None,
            Some((&data, 0o600)),
            |image| {
                if image.is_none_or(|s| s.data != data || s.stamp.mode != 0o600) {
                    return Err(ErrorKind::InvalidData.into());
                }
                verify()
            },
        )?;
        if dir.read(name, MAX_BUNDLE_ARCHIVE_BYTES as usize)? != installed {
            return Err(ErrorKind::AlreadyExists.into());
        }
        Ok(PortableBundleExportOutcome {
            archive_path: self.path.clone(),
            manifest,
            archive_bytes: data.len() as u64,
        })
    }
}

/// Explicit library export for callers that already selected a new filename.
/// Studio uses the review handle so sources cannot change during confirmation.
pub async fn export_portable_bundle(
    dest: &Path,
) -> Result<PortableBundleExportOutcome, SystemOpsError> {
    export_from(None, dest).await
}
pub async fn export_portable_bundle_from(
    roots: &PortableBundleRoots,
    dest: &Path,
) -> Result<PortableBundleExportOutcome, SystemOpsError> {
    export_from(Some(roots.clone()), dest).await
}
