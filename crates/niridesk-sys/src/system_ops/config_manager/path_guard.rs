//! Path containment and Polkit `install` argv validation guards for `ConfigFilesManager`.
//!
//! - **Managed scope**: Validates catalog entry paths before reads/writes/diffing and constructs
//!   strictly checked `pkexec install -Dm0644 <staged> <target>` argument vectors for `/etc`.
//! - **Explicitly does NOT touch**: File contents, syntax validation (`validators/`), backup files
//!   (`backups.rs`), or executing `pkexec` directly (`operations.rs`).
//! - **Fault-isolation & safety boundaries**: Rejects `..` traversal, sensitive auth/key targets,
//!   unapproved or read-only Polkit targets, dangling/escaping `/etc` symlinks, and symlinked
//!   isolated user drop-ins (`app.niridesk_proxy`, `app.niridesk_user_env`,
//!   `app.pipewire_echo_cancel`).

use std::fs;
use std::path::Path;

use super::backups::{has_parent_dir_traversal, is_sensitive_etc_path};
use super::validators::validate_staged_polkit_file;
use super::{ConfigCatalogEntry, ConfigFilesManager, SystemOpsError};

pub(super) fn is_isolated_user_dropin_spec(spec_id: &str) -> bool {
    matches!(
        spec_id,
        "app.niridesk_proxy" | "app.niridesk_user_env" | "app.pipewire_echo_cancel"
    )
}

impl ConfigFilesManager {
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
    pub(super) fn verify_safe_entry_path(
        &self,
        entry: &ConfigCatalogEntry,
    ) -> Result<(), SystemOpsError> {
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

        if is_isolated_user_dropin_spec(&entry.id) {
            if !entry.path.is_absolute() {
                return Err(SystemOpsError::PermissionDenied(format!(
                    "refusing non-absolute isolated drop-in path: {}",
                    entry.path.display()
                )));
            }
            let Ok(rel) = entry.path.strip_prefix(&self.xdg_config_dir) else {
                return Err(SystemOpsError::PermissionDenied(format!(
                    "refusing isolated drop-in outside XDG config dir: {}",
                    entry.path.display()
                )));
            };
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
            return Ok(());
        }

        // Guard parent-directory symlinks pointing into sensitive `/etc` paths even when the
        // leaf config file itself is a regular file or does not exist yet.
        let mut probe: &Path = &entry.path;
        while !probe.as_os_str().is_empty() {
            if let Ok(canon) = fs::canonicalize(probe) {
                if is_sensitive_etc_path(&canon) {
                    return Err(SystemOpsError::PermissionDenied(format!(
                        "refusing access through path resolving to sensitive location: {}",
                        entry.path.display()
                    )));
                }
                break;
            }
            let Some(parent) = probe.parent() else {
                break;
            };
            probe = parent;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;

    use super::*;
    use crate::system_ops::config_manager::{ConfigCategory, ConfigSyntaxKind};
    use crate::system_ops::create_unique_stage_dir;

    fn make_entry(
        id: &str,
        path: PathBuf,
        read_only: bool,
        requires_polkit: bool,
    ) -> ConfigCatalogEntry {
        ConfigCatalogEntry {
            id: id.to_string(),
            category: ConfigCategory::ReadOnlySystemEtc,
            syntax: ConfigSyntaxKind::IniOrConf,
            path,
            read_only,
            requires_polkit,
            exists: false,
            title_zh: String::new(),
            title_en: String::new(),
            description_zh: String::new(),
            description_en: String::new(),
        }
    }

    #[test]
    fn build_polkit_install_args_rejects_disallowed_and_unapproved_targets() {
        let stage = create_unique_stage_dir("nd-pg-test").unwrap();
        let etc_dir = stage.0.join("etc");
        fs::create_dir_all(&etc_dir).unwrap();
        let mgr = ConfigFilesManager::new(
            stage.0.join("niri"),
            stage.0.join("xdg"),
            stage.0.join("bak"),
        )
        .with_etc_root(&etc_dir);
        let staged = stage.0.join("payload.conf");
        fs::write(&staged, b"k = 1\n").unwrap();

        let ro = make_entry("etc.fstab", etc_dir.join("fstab"), true, false);
        assert!(matches!(
            mgr.build_polkit_install_args(&staged, &ro),
            Err(SystemOpsError::PermissionDenied(_))
        ));

        let unapproved = make_entry(
            "etc.arbitrary",
            etc_dir.join("arbitrary.conf"),
            false,
            true,
        );
        assert!(matches!(
            mgr.build_polkit_install_args(&staged, &unapproved),
            Err(SystemOpsError::PermissionDenied(_))
        ));

        let traversal = make_entry(
            "etc.modules_load_niridesk",
            etc_dir.join("modules-load.d/../shadow"),
            false,
            true,
        );
        assert!(matches!(
            mgr.build_polkit_install_args(&staged, &traversal),
            Err(SystemOpsError::PermissionDenied(_))
        ));
    }

    #[test]
    fn verify_safe_entry_path_rejects_escaping_and_isolated_symlinks() {
        let stage = create_unique_stage_dir("nd-pg-sym").unwrap();
        let etc_dir = stage.0.join("etc");
        let xdg_dir = stage.0.join("xdg");
        let outside = stage.0.join("outside.conf");
        fs::create_dir_all(etc_dir.join("sysctl.d")).unwrap();
        fs::create_dir_all(xdg_dir.join("environment.d")).unwrap();
        fs::write(&outside, b"secret=1\n").unwrap();

        let escaping = etc_dir.join("sysctl.d/99-escape.conf");
        symlink(&outside, &escaping).unwrap();
        let mgr = ConfigFilesManager::new(
            stage.0.join("niri"),
            &xdg_dir,
            stage.0.join("bak"),
        )
        .with_etc_root(&etc_dir);

        let etc_entry = make_entry("etc.sysctl_escape", escaping, false, true);
        assert!(matches!(
            mgr.verify_safe_entry_path(&etc_entry),
            Err(SystemOpsError::PermissionDenied(_))
        ));

        let dangling = etc_dir.join("sysctl.d/99-dangling.conf");
        symlink(stage.0.join("missing.conf"), &dangling).unwrap();
        let dangling_entry = make_entry("etc.sysctl_dangling", dangling, false, true);
        assert!(matches!(
            mgr.verify_safe_entry_path(&dangling_entry),
            Err(SystemOpsError::PermissionDenied(_))
        ));

        let iso_link = xdg_dir.join("environment.d/60-niridesk-proxy.conf");
        symlink(&outside, &iso_link).unwrap();
        let mut iso_entry = make_entry("app.niridesk_proxy", iso_link, false, false);
        iso_entry.category = ConfigCategory::DesktopApps;
        assert!(matches!(
            mgr.verify_safe_entry_path(&iso_entry),
            Err(SystemOpsError::PermissionDenied(_))
        ));

        let mut iso_outside = make_entry("app.niridesk_proxy", outside.clone(), false, false);
        iso_outside.category = ConfigCategory::DesktopApps;
        assert!(matches!(
            mgr.verify_safe_entry_path(&iso_outside),
            Err(SystemOpsError::PermissionDenied(_))
        ));

        // Parent directory symlink pointing to sensitive directory (e.g. `sudoers.d`).
        let sens_dir = stage.0.join("sudoers.d");
        fs::create_dir_all(&sens_dir).unwrap();
        let sens_file = sens_dir.join("99-rule");
        fs::write(&sens_file, b"rule\n").unwrap();
        let parent_link = xdg_dir.join("alacritty");
        symlink(&sens_dir, &parent_link).unwrap();
        let mut parent_entry = make_entry(
            "app.alacritty",
            parent_link.join("99-rule"),
            false,
            false,
        );
        parent_entry.category = ConfigCategory::DesktopApps;
        assert!(matches!(
            mgr.verify_safe_entry_path(&parent_entry),
            Err(SystemOpsError::PermissionDenied(_))
        ));
    }
}
