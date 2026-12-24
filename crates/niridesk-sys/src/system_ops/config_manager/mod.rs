//! Categorized user & system configuration file manager (`ConfigFilesManager`) providing
//! dynamic config discovery, pure-Rust LCS unified diff preview, syntax validation (`niri validate -c`,
//! JSON, TOML/INI), timestamped backup/prune/one-click undo, and Polkit-staged `/etc` writes.
//!
//! - **Managed paths & APIs**: Niri modular KDL tree (`config.kdl`, `conf/*.kdl`, including isolated
//!   `conf/render-guard.kdl`, `conf/custom-binds.kdl`, and `conf/custom-window-rules.kdl`), desktop
//!   user dotfiles (`$XDG_CONFIG_HOME/*`, `~/.bashrc`, isolated `environment.d/60-niridesk-proxy.conf`,
//!   `environment.d/61-niridesk-user-env.conf`, `pipewire/pipewire.conf.d/52-niridesk-echo-cancel.conf`),
//!   `/etc/{pacman,makepkg,mkinitcpio}.conf`, `/etc/sysctl.d/*.conf`, `/etc/tmpfiles.d/*.conf`,
//!   `/etc/modules-load.d/99-niridesk-studio.conf`, `/etc/modprobe.d/*.conf` (including isolated
//!   `99-niridesk-blacklist.conf`), `/etc/udev/rules.d/*.rules`, `/etc/fstab` (read-only guard);
//!   backups in `$XDG_STATE_HOME/niridesk/config-backups/<spec_id>/`; `pkexec install -Dm0644`.
//! - **Explicitly does NOT touch**: Sensitive credential/identity targets (`shadow`, `passwd`,
//!   `sudoers.d`, `polkit-1`, SSH host/private keys, `wpa_supplicant`) or unapproved arbitrary paths.
//! - **Fault-isolation & safety boundaries**: Rejects symlinks escaping `/etc`, symlinked isolated
//!   drop-ins/parent dirs, NUL bytes, and oversized payloads (`> 512 KiB`); preserves `0600` mode for
//!   proxy/session-env drop-ins; stages KDL validation in isolated `0700` temp trees so invalid
//!   edits never overwrite live configs; exposes `pub(crate)` Polkit & drop-in validation primitives
//!   for sibling modules.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::db::state_root_dir;
use crate::fs_safe;
use crate::niri::{default_niri_config_path, validate_niri_config};

use super::{SystemOpsError, atomic_write_file, command_in_path, copy_kdl_tree, create_unique_stage_dir};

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
mod validators;

#[cfg(test)]
mod tests;


pub(crate) use backups::{
    StagedPolkitFile, create_config_backup_bytes, is_sensitive_etc_path, run_pkexec_args,
    write_staged_polkit_file,
};
use backups::{has_parent_dir_traversal, sanitize_backup_dir_name};
pub(crate) use validators::{validate_ini_or_conf_text, validate_jsonc_text, validate_proxy_env_dropin_text, validate_staged_polkit_file, validate_user_env_dropin_text};
pub use validators::generate_unified_diff;
use validators::{validate_modprobe_blacklist_text, validate_modules_load_text, validate_spa_json_text, validate_toml_or_ini};

pub(crate) const SPEC_ID_ZRAM: &str = "etc.zram";
pub(crate) const SPEC_ID_MODULES_LOAD: &str = "etc.modules_load_niridesk";
pub(crate) const SPEC_ID_MODPROBE_BLACKLIST: &str = "etc.modprobe_blacklist_niridesk";
fn is_isolated_user_dropin_spec(spec_id: &str) -> bool {
    matches!(
        spec_id,
        "app.niridesk_proxy" | "app.niridesk_user_env" | "app.pipewire_echo_cancel"
    )
}

fn user_config_file_mode(spec_id: &str) -> u32 {
    if matches!(spec_id, "app.niridesk_proxy" | "app.niridesk_user_env") {
        0o600
    } else {
        0o644
    }
}

pub struct ConfigFilesManager {
    niri_dir: PathBuf,
    xdg_config_dir: PathBuf,
    home_dir: PathBuf,
    etc_dir: PathBuf,
    backups_root: PathBuf,
}

impl ConfigFilesManager {
    pub fn new(
        niri_dir: impl Into<PathBuf>,
        xdg_config_dir: impl Into<PathBuf>,
        backups_root: impl Into<PathBuf>,
    ) -> Self {
        let xdg_config_dir = xdg_config_dir.into();
        let home_dir = env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                if xdg_config_dir.file_name().and_then(|n| n.to_str()) == Some(".config") {
                    xdg_config_dir
                        .parent()
                        .unwrap_or_else(|| Path::new("/"))
                        .to_path_buf()
                } else {
                    xdg_config_dir.clone()
                }
            });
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
        let xdg_cfg = env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .unwrap_or_else(|| PathBuf::from("/etc/xdg"));
        let backups_root = state_root_dir().join("config-backups");
        Self::new(niri_dir, xdg_cfg, backups_root)
    }



    /// Build and strictly validate `pkexec` argv (`install -Dm0644 <staged> <target>`, no shell).
    pub fn build_polkit_install_args(
        &self,
        staged_path: &Path,
        entry: &ConfigCatalogEntry,
    ) -> Result<Vec<String>, SystemOpsError> {
        if entry.read_only || !entry.requires_polkit {
            return Err(SystemOpsError::PermissionDenied(format!(
                "{} is not configured as a Polkit-editable target",
                entry.path.display()
            )));
        }
        if !entry.path.is_absolute()
            || has_parent_dir_traversal(&entry.path)
            || !entry.path.starts_with(&self.etc_dir)
            || is_sensitive_etc_path(&entry.path)
        {
            return Err(SystemOpsError::PermissionDenied(format!(
                "refusing privileged write outside safe /etc targets: {}",
                entry.path.display()
            )));
        }

        // Verify the target matches an approved catalog entry (never arbitrary /etc paths).
        let approved = self
            .catalog()
            .into_iter()
            .any(|c| c.id == entry.id && c.path == entry.path && c.requires_polkit && !c.read_only);
        if !approved {
            return Err(SystemOpsError::PermissionDenied(format!(
                "unapproved privileged config target: {}",
                entry.path.display()
            )));
        }

        if let Ok(rel) = entry.path.strip_prefix(&self.etc_dir) {
            let Ok(etc_canon) = fs::canonicalize(&self.etc_dir) else {
                return Err(SystemOpsError::PermissionDenied(
                    "unable to canonicalize /etc root".into(),
                ));
            };
            let mut cur = self.etc_dir.clone();
            for comp in rel.components() {
                cur.push(comp);
                if let Ok(meta) = fs::symlink_metadata(&cur)
                    && meta.file_type().is_symlink()
                {
                    let Ok(target_canon) = fs::canonicalize(&cur) else {
                        return Err(SystemOpsError::PermissionDenied(
                            "refusing write to dangling or unreadable /etc symlink".into(),
                        ));
                    };
                    if !target_canon.starts_with(&etc_canon) || is_sensitive_etc_path(&target_canon)
                    {
                        return Err(SystemOpsError::PermissionDenied(format!(
                            "refusing privileged write through escaping symlink: {}",
                            cur.display()
                        )));
                    }
                }
            }
        }

        validate_staged_polkit_file(staged_path)?;

        Ok(vec![
            "install".to_string(),
            "-Dm0644".to_string(),
            staged_path.to_string_lossy().into_owned(),
            entry.path.to_string_lossy().into_owned(),
        ])
    }

    /// Enforce path-traversal, sensitive-target, and symlink containment guards before reading or
    /// modifying `entry`.
    fn verify_safe_entry_path(&self, entry: &ConfigCatalogEntry) -> Result<(), SystemOpsError> {
        if has_parent_dir_traversal(&entry.path) || is_sensitive_etc_path(&entry.path) {
            return Err(SystemOpsError::PermissionDenied(format!(
                "refusing access to unsafe config path: {}",
                entry.path.display()
            )));
        }

        if entry.requires_polkit {
            if !entry.path.is_absolute() || !entry.path.starts_with(&self.etc_dir) {
                return Err(SystemOpsError::PermissionDenied(format!(
                    "refusing access outside /etc root: {}",
                    entry.path.display()
                )));
            }
            if let Ok(rel) = entry.path.strip_prefix(&self.etc_dir) {
                let etc_canon = fs::canonicalize(&self.etc_dir).ok();
                let mut cur = self.etc_dir.clone();
                for comp in rel.components() {
                    cur.push(comp);
                    if let Ok(meta) = fs::symlink_metadata(&cur)
                        && meta.file_type().is_symlink()
                    {
                        let (Some(etc_c), Ok(target_c)) =
                            (etc_canon.as_ref(), fs::canonicalize(&cur))
                        else {
                            return Err(SystemOpsError::PermissionDenied(format!(
                                "refusing access through dangling /etc symlink: {}",
                                cur.display()
                            )));
                        };
                        if !target_c.starts_with(etc_c) || is_sensitive_etc_path(&target_c) {
                            return Err(SystemOpsError::PermissionDenied(format!(
                                "refusing access through escaping /etc symlink: {}",
                                cur.display()
                            )));
                        }
                    }
                }
            }
            return Ok(());
        }

        if is_isolated_user_dropin_spec(&entry.id)
            && let Ok(rel) = entry.path.strip_prefix(&self.xdg_config_dir)
        {
            let mut cur = self.xdg_config_dir.clone();
            for comp in rel.components() {
                cur.push(comp);
                if let Ok(meta) = fs::symlink_metadata(&cur)
                    && meta.file_type().is_symlink()
                {
                    return Err(SystemOpsError::PermissionDenied(format!(
                        "refusing access through symlinked isolated drop-in path: {}",
                        cur.display()
                    )));
                }
            }
            return Ok(());
        }

        if let Ok(meta) = fs::symlink_metadata(&entry.path)
            && meta.file_type().is_symlink()
        {
            let Ok(target_c) = fs::canonicalize(&entry.path) else {
                return Err(SystemOpsError::PermissionDenied(format!(
                    "refusing access to dangling config symlink: {}",
                    entry.path.display()
                )));
            };
            if is_sensitive_etc_path(&target_c) {
                return Err(SystemOpsError::PermissionDenied(format!(
                    "refusing access to symlink targeting sensitive file: {}",
                    entry.path.display()
                )));
            }
        }
        Ok(())
    }

    pub fn find_entry(&self, spec_id: &str) -> Result<ConfigCatalogEntry, SystemOpsError> {
        self.catalog()
            .into_iter()
            .find(|e| e.id == spec_id)
            .ok_or_else(|| SystemOpsError::Validation(format!("unknown config spec: {spec_id}")))
    }

    pub fn read_config_text(&self, spec_id: &str) -> Result<String, SystemOpsError> {
        let entry = self.find_entry(spec_id)?;
        self.verify_safe_entry_path(&entry)?;
        let reject_symlink = is_isolated_user_dropin_spec(&entry.id);
        match fs_safe::read_string_bounded_strict(
            &entry.path,
            MAX_CONFIG_FILE_BYTES,
            reject_symlink,
        ) {
            Ok(text) => Ok(text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
            Err(e) if reject_symlink && e.kind() == std::io::ErrorKind::PermissionDenied => {
                Err(SystemOpsError::PermissionDenied(format!(
                    "refusing access through symlinked or non-regular isolated drop-in: {}",
                    entry.path.display()
                )))
            }
            Err(e) => Err(SystemOpsError::Io(e)),
        }
    }

    pub fn preview_diff(&self, spec_id: &str, proposed_text: &str) -> Result<String, SystemOpsError> {
        let entry = self.find_entry(spec_id)?;
        self.verify_safe_entry_path(&entry)?;
        let reject_symlink = is_isolated_user_dropin_spec(&entry.id);
        let current = match fs_safe::read_string_bounded_strict(
            &entry.path,
            MAX_CONFIG_FILE_BYTES,
            reject_symlink,
        ) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) if reject_symlink && e.kind() == std::io::ErrorKind::PermissionDenied => {
                return Err(SystemOpsError::PermissionDenied(format!(
                    "refusing access through symlinked or non-regular isolated drop-in: {}",
                    entry.path.display()
                )));
            }
            Err(e) => return Err(SystemOpsError::Io(e)),
        };
        let label = entry
            .path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(&entry.id);
        Ok(generate_unified_diff(&current, proposed_text, label))
    }

    /// Validate syntax of `proposed_text` for `spec_id` without modifying the live file!
    pub async fn validate_proposed_content(
        &self,
        spec_id: &str,
        proposed_text: &str,
    ) -> Result<(), SystemOpsError> {
        let entry = self.find_entry(spec_id)?;
        if entry.read_only {
            return Err(SystemOpsError::PermissionDenied(format!(
                "{} is a read-only system file",
                entry.path.display()
            )));
        }
        if proposed_text.contains('\0') {
            return Err(SystemOpsError::Validation(
                "configuration text must not contain NUL bytes".into(),
            ));
        }
        if proposed_text.len() > MAX_CONFIG_FILE_BYTES {
            return Err(SystemOpsError::Validation(format!(
                "configuration text exceeds maximum allowed size ({MAX_CONFIG_FILE_BYTES} bytes)"
            )));
        }

        match entry.id.as_str() {
            "app.zed" => {
                validate_jsonc_text(proposed_text)?;
                return Ok(());
            }
            "app.niridesk_proxy" => {
                validate_proxy_env_dropin_text(proposed_text)?;
                return Ok(());
            }
            "app.niridesk_user_env" => {
                validate_user_env_dropin_text(proposed_text)?;
                return Ok(());
            }
            "app.pipewire_echo_cancel" => {
                validate_spa_json_text(proposed_text)?;
                return Ok(());
            }
            "etc.modules_load_niridesk" => {
                validate_modules_load_text(proposed_text)?;
                return Ok(());
            }
            "etc.modprobe_blacklist_niridesk" => {
                validate_modprobe_blacklist_text(proposed_text)?;
                return Ok(());
            }
            _ => {}
        }

        match entry.syntax {
            ConfigSyntaxKind::Json => {
                serde_json::from_str::<Value>(proposed_text)?;
            }
            ConfigSyntaxKind::IniOrConf | ConfigSyntaxKind::Toml => {
                validate_toml_or_ini(
                    proposed_text,
                    matches!(entry.syntax, ConfigSyntaxKind::Toml),
                )?;
            }
            ConfigSyntaxKind::PlainText => {}
            ConfigSyntaxKind::Kdl => {
                // Stage a `0o700` temporary copy of `niri_dir`, substitute the proposed file, and run `niri validate -c`!
                if command_in_path("niri") {
                    let niri_dir = self.niri_dir.clone();
                    let entry_path = entry.path.clone();
                    let proposed_bytes = proposed_text.as_bytes().to_vec();
                    let (stage_guard, check_root) = tokio::task::spawn_blocking(move || {
                        let stage = create_unique_stage_dir("niridesk-kdl-stage")?;
                        copy_kdl_tree(&niri_dir, &stage.0)?;
                        let rel = entry_path
                            .strip_prefix(&niri_dir)
                            .unwrap_or_else(|_| Path::new("staged.kdl"));
                        let staged_target = stage.0.join(rel);
                        if let Some(p) = staged_target.parent() {
                            fs::create_dir_all(p)?;
                        }
                        fs::write(&staged_target, &proposed_bytes)?;
                        let check_root = if stage.0.join("config.kdl").is_file() {
                            stage.0.join("config.kdl")
                        } else {
                            staged_target
                        };
                        Ok::<_, std::io::Error>((stage, check_root))
                    })
                    .await
                    .map_err(|e| SystemOpsError::Io(std::io::Error::other(e.to_string())))??;

                    let res = validate_niri_config(&check_root).await;
                    drop(stage_guard);
                    res?;
                }
            }
        }
        Ok(())
    }

    /// Validate `proposed_text`, save a timestamped backup of the prior file under
    /// `~/.local/state/niridesk/config-backups/<spec_id>/`, and write atomically
    /// (directly for user configs, or via `pkexec install -Dm0644` for `/etc` configs).
    pub async fn save_config_with_backup(
        &self,
        spec_id: &str,
        proposed_text: &str,
    ) -> Result<Option<ConfigBackupMeta>, SystemOpsError> {
        let entry = self.find_entry(spec_id)?;
        self.verify_safe_entry_path(&entry)?;
        self.validate_proposed_content(spec_id, proposed_text).await?;

        let reject_symlink = is_isolated_user_dropin_spec(&entry.id);
        let backup_meta = match fs_safe::read_bytes_bounded_strict(
            &entry.path,
            MAX_CONFIG_FILE_BYTES,
            reject_symlink,
        ) {
            Ok(old_bytes) => Some(create_config_backup_bytes(
                &self.backups_root,
                spec_id,
                &old_bytes,
            )?),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
            Err(err)
                if entry.requires_polkit && err.kind() == std::io::ErrorKind::PermissionDenied =>
            {
                None
            }
            Err(err) if reject_symlink && err.kind() == std::io::ErrorKind::PermissionDenied => {
                return Err(SystemOpsError::PermissionDenied(format!(
                    "refusing access through symlinked or non-regular isolated drop-in: {}",
                    entry.path.display()
                )));
            }
            Err(err) => return Err(SystemOpsError::Io(err)),
        };

        if entry.requires_polkit {
            let staged = write_staged_polkit_file(proposed_text.as_bytes())?;
            let args = self.build_polkit_install_args(&staged.file_path, &entry)?;
            run_pkexec_args(&args).await?;
        } else {
            atomic_write_file(
                &entry.path,
                proposed_text.as_bytes(),
                user_config_file_mode(spec_id),
            )?;
        }
        Ok(backup_meta)
    }

    /// List timestamped backups for `spec_id` newest-first.
    pub fn list_backups(&self, spec_id: &str) -> Vec<ConfigBackupMeta> {
        let spec_dir = self.backups_root.join(sanitize_backup_dir_name(spec_id));
        let Ok(entries) = fs::read_dir(&spec_dir) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for item in entries.flatten() {
            let path = item.path();
            if path.extension().and_then(|e| e.to_str()) != Some("bak") {
                continue;
            }
            let fname = item.file_name().to_string_lossy().into_owned();
            let ts_ms = fname
                .trim_end_matches(".bak")
                .parse::<u64>()
                .unwrap_or(0);
            let byte_len = item.metadata().map_or(0, |m| m.len());
            out.push(ConfigBackupMeta {
                backup_id: fname,
                spec_id: spec_id.to_string(),
                created_at_ms: ts_ms,
                backup_path: path,
                byte_len,
            });
        }
        out.sort_by_key(|b| std::cmp::Reverse(b.created_at_ms));
        out
    }

    /// One-click undo restoring the most recent backup of `spec_id` (validated before committing;
    /// uses `pkexec install -Dm0644` for Polkit-managed `/etc` targets).
    pub async fn undo_last_change(&self, spec_id: &str) -> Result<ConfigBackupMeta, SystemOpsError> {
        let entry = self.find_entry(spec_id)?;
        if entry.read_only {
            return Err(SystemOpsError::PermissionDenied(
                "cannot modify read-only system file".into(),
            ));
        }
        self.verify_safe_entry_path(&entry)?;
        let mut backups = self.list_backups(spec_id);
        let Some(latest) = backups.drain(..).next() else {
            return Err(SystemOpsError::Validation(format!(
                "no saved backup found for {spec_id}"
            )));
        };
        let text = match fs_safe::read_string_bounded_strict(
            &latest.backup_path,
            MAX_CONFIG_FILE_BYTES,
            true,
        ) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                return Err(SystemOpsError::PermissionDenied(
                    "refusing to restore backup from symlink or non-regular file".into(),
                ));
            }
            Err(e) => return Err(SystemOpsError::Io(e)),
        };
        self.validate_proposed_content(spec_id, &text).await?;
        if entry.requires_polkit {
            let staged = write_staged_polkit_file(text.as_bytes())?;
            let args = self.build_polkit_install_args(&staged.file_path, &entry)?;
            run_pkexec_args(&args).await?;
        } else {
            atomic_write_file(&entry.path, text.as_bytes(), user_config_file_mode(spec_id))?;
        }
        // Archive the applied snapshot into `restored/` so repeated Undo steps back through history.
        if let Some(parent) = latest.backup_path.parent()
            && let Some(fname) = latest.backup_path.file_name()
        {
            let restored_dir = parent.join("restored");
            if fs::create_dir_all(&restored_dir).is_ok() {
                let _ = fs::rename(&latest.backup_path, restored_dir.join(fname));
            }
        }
        Ok(latest)
    }
}
