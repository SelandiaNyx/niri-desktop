//! Read, diff preview, syntax validation, backup-guarded save, backup listing, and one-click undo
//! workflows for `ConfigFilesManager`.
//!
//! - **Managed scope**: End-to-end transaction lifecycle over catalog entries: bounded strict
//!   reads, unified diff preview, staged KDL/JSON/TOML/INI/drop-in validation, timestamped backup
//!   creation, atomic user-file writes (`0o600` for proxy/env drop-ins, `0o644` otherwise), and
//!   Polkit-staged `/etc` writes/rollbacks.
//! - **Explicitly does NOT touch**: Catalog enumeration (`catalog/`), low-level backup pruning and
//!   Polkit staging primitives (`backups.rs`), parser implementations (`validators/`), or path
//!   containment checks (`path_guard.rs`).
//! - **Fault-isolation & safety boundaries**: Rejects NUL bytes, payloads exceeding
//!   `MAX_CONFIG_FILE_BYTES` (512 KiB), symlinked isolated drop-ins, and unvalidated writes; KDL
//!   validation stages edits in an isolated `0o700` temp tree before invoking `niri validate -c`;
//!   undo validates the snapshot before committing and archives restored backups under `restored/`.

use std::fs;
use std::path::Path;

use serde_json::Value;

use crate::fs_safe;
use crate::niri::validate_niri_config;

use super::backups::{
    MAX_BACKUP_DIR_SCAN_ITEMS, create_config_backup_bytes, prune_old_backups, run_pkexec_args,
    sanitize_backup_dir_name, write_staged_polkit_file,
};
use super::path_guard::is_isolated_user_dropin_spec;
use super::validators::{
    generate_unified_diff, validate_jsonc_text, validate_modprobe_blacklist_text,
    validate_modules_load_text, validate_proxy_env_dropin_text, validate_spa_json_text,
    validate_toml_or_ini, validate_user_env_dropin_text,
};
use super::super::{command_in_path, copy_kdl_tree, create_unique_stage_dir};
use super::{
    ConfigBackupMeta, ConfigCatalogEntry, ConfigFilesManager, ConfigSyntaxKind,
    MAX_CONFIG_BACKUPS_PER_SPEC, MAX_CONFIG_FILE_BYTES, SystemOpsError,
};

fn user_config_file_mode(spec_id: &str) -> u32 {
    if matches!(spec_id, "app.niridesk_proxy" | "app.niridesk_user_env") {
        0o600
    } else {
        0o644
    }
}

impl ConfigFilesManager {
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
                        let rel = entry_path
                            .strip_prefix(&niri_dir)
                            .unwrap_or_else(|_| Path::new("staged.kdl"));
                        if rel.components().any(|c| {
                            !matches!(
                                c,
                                std::path::Component::Normal(_) | std::path::Component::CurDir
                            )
                        }) {
                            return Err(std::io::Error::new(
                                std::io::ErrorKind::PermissionDenied,
                                format!(
                                    "refusing unsafe staged KDL path: {}",
                                    entry_path.display()
                                ),
                            ));
                        }
                        let stage = create_unique_stage_dir("niridesk-kdl-stage")?;
                        copy_kdl_tree(&niri_dir, &stage.0)?;
                        let staged_target = stage.0.join(rel);
                        crate::fs_safe::atomic_write_bytes_strict(
                            &staged_target,
                            &proposed_bytes,
                            0o600,
                            true,
                        )?;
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
            fs_safe::atomic_write_bytes_strict(
                &entry.path,
                proposed_text.as_bytes(),
                user_config_file_mode(spec_id),
                reject_symlink,
            )?;
        }
        Ok(backup_meta)
    }

    /// List timestamped backups for `spec_id` newest-first.
    pub fn list_backups(&self, spec_id: &str) -> Vec<ConfigBackupMeta> {
        let spec_dir = self.backups_root.join(sanitize_backup_dir_name(spec_id));
        let Ok(dir_meta) = fs::symlink_metadata(&spec_dir) else {
            return Vec::new();
        };
        if dir_meta.file_type().is_symlink() || !dir_meta.is_dir() {
            return Vec::new();
        }
        let Ok(entries) = fs::read_dir(&spec_dir) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for item in entries.take(MAX_BACKUP_DIR_SCAN_ITEMS).flatten() {
            let path = item.path();
            if path.extension().and_then(|e| e.to_str()) != Some("bak") {
                continue;
            }
            let fname = item.file_name().to_string_lossy().into_owned();
            let ts_ms = fname
                .trim_end_matches(".bak")
                .parse::<u64>()
                .unwrap_or(0);
            // Never follow symlinks when stating backup metadata; symlinked `.bak` entries stay
            // visible so `undo_last_change` explicitly rejects them with `PermissionDenied`.
            let byte_len = fs::symlink_metadata(&path).map_or(0, |m| m.len());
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
        let reject_symlink = is_isolated_user_dropin_spec(&entry.id);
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
            fs_safe::atomic_write_bytes_strict(
                &entry.path,
                text.as_bytes(),
                user_config_file_mode(spec_id),
                reject_symlink,
            )?;
        }
        // Archive the applied snapshot into `restored/` so repeated Undo steps back through history.
        if let Some(parent) = latest.backup_path.parent()
            && let Some(fname) = latest.backup_path.file_name()
        {
            let restored_dir = parent.join("restored");
            if fs_safe::ensure_owned_private_dir(&restored_dir).is_ok() {
                let _ = fs::rename(&latest.backup_path, restored_dir.join(fname));
                prune_old_backups(&restored_dir, MAX_CONFIG_BACKUPS_PER_SPEC);
            }
        }
        Ok(latest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_config_file_mode_locks_down_sensitive_dropins() {
        assert_eq!(user_config_file_mode("app.niridesk_proxy"), 0o600);
        assert_eq!(user_config_file_mode("app.niridesk_user_env"), 0o600);
        assert_eq!(user_config_file_mode("app.pipewire_echo_cancel"), 0o644);
        assert_eq!(user_config_file_mode("app.zed"), 0o644);
    }
}
