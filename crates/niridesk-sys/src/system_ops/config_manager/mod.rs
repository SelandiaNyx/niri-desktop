//! Categorized user & system configuration file manager (`ConfigFilesManager`) facade uniting
//! dynamic catalog discovery, path/Polkit safety guards, syntax validation, unified diff preview,
//! timestamped backup/prune/undo, and atomic/Polkit-staged writes.
//!
//! - **Submodule layout**:
//!   - `catalog/`: Three-category dynamic discovery (`NiriModules`, `DesktopApps`, `ReadOnlySystemEtc`).
//!   - `validators/`: Pure-Rust LCS unified diff and strict syntax/drop-in validators.
//!   - `backups`: Timestamped backups, pruning, Polkit staging files, and sensitive `/etc` guards.
//!   - `path_guard`: Entry path containment, isolated drop-in symlink guards, and `pkexec install` argv builder.
//!   - `operations`: Read, diff preview, validation, backup-guarded save, backup listing, and one-click undo.
//! - **Managed paths & APIs**: Niri modular KDL tree (`config.kdl`, `conf/*.kdl`, isolated custom
//!   drop-ins), desktop user dotfiles (`$XDG_CONFIG_HOME/*`, `~/.bashrc`, isolated `environment.d`
//!   and PipeWire drop-ins), approved `/etc` files & drop-ins, `/etc/fstab` (read-only guard), and
//!   backups in `$XDG_STATE_HOME/niridesk/config-backups/<spec_id>/`.
//! - **Explicitly does NOT touch**: Sensitive credential/identity targets (`shadow`, `passwd`,
//!   `sudoers.d`, `polkit-1`, SSH host/private keys, `wpa_supplicant`) or unapproved arbitrary paths.
//! - **Fault-isolation & safety boundaries**: Rejects symlinks escaping `/etc`, symlinked isolated
//!   drop-ins/parent dirs, NUL bytes, and oversized payloads (`> 512 KiB`); preserves `0600` mode for
//!   proxy/session-env drop-ins; exposes `pub(crate)` Polkit & drop-in validation primitives for
//!   sibling modules.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::db::state_root_dir;
use crate::niri::default_niri_config_path;

use super::SystemOpsError;

const MAX_CONFIG_BACKUPS_PER_SPEC: usize = 10;
const MAX_CONFIG_FILE_BYTES: usize = 512 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigCategory {
    NiriModules,
    DesktopApps,
    ReadOnlySystemEtc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigSyntaxKind {
    Kdl,
    Json,
    IniOrConf,
    Toml,
    PlainText,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigCatalogEntry {
    pub id: String,
    pub category: ConfigCategory,
    pub syntax: ConfigSyntaxKind,
    pub path: PathBuf,
    pub read_only: bool,
    #[serde(default)]
    pub requires_polkit: bool,
    pub exists: bool,
    pub title_zh: String,
    pub title_en: String,
    pub description_zh: String,
    pub description_en: String,
}

impl ConfigCatalogEntry {
    pub fn title(&self, is_zh: bool) -> &str {
        if is_zh {
            &self.title_zh
        } else {
            &self.title_en
        }
    }

    pub fn description(&self, is_zh: bool) -> &str {
        if is_zh {
            &self.description_zh
        } else {
            &self.description_en
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigBackupMeta {
    pub backup_id: String,
    pub spec_id: String,
    pub created_at_ms: u64,
    pub backup_path: PathBuf,
    pub byte_len: u64,
}

mod backups;
mod catalog;
mod operations;
mod path_guard;
mod validators;

#[cfg(test)]
use std::env;
#[cfg(test)]
use std::fs;
#[cfg(test)]
mod tests;
#[cfg(test)]
use validators::validate_toml_or_ini;

pub(crate) use backups::{
    StagedPolkitFile, create_config_backup_bytes, is_sensitive_etc_path, run_pkexec_args,
    write_staged_polkit_file,
};
pub use validators::generate_unified_diff;
pub(crate) use validators::{
    validate_ini_or_conf_text, validate_jsonc_text, validate_proxy_env_dropin_text,
    validate_staged_polkit_file, validate_user_env_dropin_text,
};

pub(crate) const SPEC_ID_ZRAM: &str = "etc.zram";
pub(crate) const SPEC_ID_MODULES_LOAD: &str = "etc.modules_load_niridesk";
pub(crate) const SPEC_ID_MODPROBE_BLACKLIST: &str = "etc.modprobe_blacklist_niridesk";

pub struct ConfigFilesManager {
    niri_dir: PathBuf,
    xdg_config_dir: PathBuf,
    home_dir: PathBuf,
    etc_dir: PathBuf,
    backups_root: PathBuf,
}

fn resolve_default_xdg_config_from(xdg_result: std::io::Result<PathBuf>) -> PathBuf {
    xdg_result
        .ok()
        .filter(|p| !p.as_os_str().is_empty() && p.is_absolute())
        .unwrap_or_else(|| PathBuf::from("/etc/xdg"))
}

fn resolve_home_dir_from(home_result: std::io::Result<PathBuf>, xdg_config_dir: &Path) -> PathBuf {
    home_result
        .ok()
        .filter(|p| !p.as_os_str().is_empty() && p.is_absolute())
        .unwrap_or_else(|| {
            if xdg_config_dir.file_name().and_then(|n| n.to_str()) == Some(".config") {
                xdg_config_dir
                    .parent()
                    .unwrap_or_else(|| Path::new("/"))
                    .to_path_buf()
            } else {
                xdg_config_dir.to_path_buf()
            }
        })
}

impl ConfigFilesManager {
    pub fn new(
        niri_dir: impl Into<PathBuf>,
        xdg_config_dir: impl Into<PathBuf>,
        backups_root: impl Into<PathBuf>,
    ) -> Self {
        let xdg_config_dir = xdg_config_dir.into();
        let home_dir =
            resolve_home_dir_from(crate::fs_safe::resolve_home_dir_trusted(), &xdg_config_dir);
        Self {
            niri_dir: niri_dir.into(),
            xdg_config_dir,
            home_dir,
            etc_dir: PathBuf::from("/etc"),
            backups_root: backups_root.into(),
        }
    }

    pub fn with_home_dir(mut self, home_dir: impl Into<PathBuf>) -> Self {
        self.home_dir = home_dir.into();
        self
    }

    pub fn with_etc_root(mut self, etc_dir: impl Into<PathBuf>) -> Self {
        self.etc_dir = etc_dir.into();
        self
    }

    pub fn from_default_paths() -> Self {
        let root_cfg = default_niri_config_path();
        let niri_dir = root_cfg
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        let xdg_cfg = resolve_default_xdg_config_from(crate::fs_safe::resolve_xdg_dir_strict(
            "XDG_CONFIG_HOME",
            ".config",
        ));
        let backups_root = state_root_dir().join("config-backups");
        Self::new(niri_dir, xdg_cfg, backups_root)
    }
}

#[cfg(test)]
mod default_xdg_tests {
    use std::io;
    use std::path::{Path, PathBuf};

    use super::{resolve_default_xdg_config_from, resolve_home_dir_from};

    #[test]
    fn resolve_default_xdg_config_accepts_absolute_and_falls_back_otherwise() {
        assert_eq!(
            resolve_default_xdg_config_from(Ok(PathBuf::from("/home/user/.config"))),
            PathBuf::from("/home/user/.config")
        );
        assert_eq!(
            resolve_default_xdg_config_from(Ok(PathBuf::from("relative/.config"))),
            PathBuf::from("/etc/xdg")
        );
        assert_eq!(
            resolve_default_xdg_config_from(Ok(PathBuf::from(""))),
            PathBuf::from("/etc/xdg")
        );
        assert_eq!(
            resolve_default_xdg_config_from(Err(io::Error::new(
                io::ErrorKind::NotFound,
                "no trusted home",
            ))),
            PathBuf::from("/etc/xdg")
        );
    }

    #[test]
    fn resolve_home_dir_accepts_absolute_and_falls_back_to_xdg_parent() {
        let xdg_dot_config = Path::new("/home/bob/.config");
        assert_eq!(
            resolve_home_dir_from(Ok(PathBuf::from("/home/alice")), xdg_dot_config),
            PathBuf::from("/home/alice")
        );
        assert_eq!(
            resolve_home_dir_from(Ok(PathBuf::from("relative/home")), xdg_dot_config),
            PathBuf::from("/home/bob")
        );
        assert_eq!(
            resolve_home_dir_from(Ok(PathBuf::from("")), xdg_dot_config),
            PathBuf::from("/home/bob")
        );
        assert_eq!(
            resolve_home_dir_from(
                Err(io::Error::new(io::ErrorKind::NotFound, "no trusted home")),
                xdg_dot_config,
            ),
            PathBuf::from("/home/bob")
        );
        let custom_xdg = Path::new("/custom/xdg");
        assert_eq!(
            resolve_home_dir_from(
                Err(io::Error::new(io::ErrorKind::NotFound, "no trusted home")),
                custom_xdg,
            ),
            PathBuf::from("/custom/xdg")
        );
    }
}
