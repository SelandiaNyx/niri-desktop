//! Three-category dynamic configuration file catalog (`NiriModules`, `DesktopApps`, `ReadOnlySystemEtc`).
//!
//! Decomposed into cohesive submodules:
//! - `niri_and_apps`: Static Niri modular KDL files and XDG desktop dotfiles.
//! - `system_etc`: Static `/etc` entries, symlink-guarded `etc.xe_psr`, and bounded dynamic `/etc` discovery.
//! - `tests`: Symlink-escape rejection and per-directory deterministic cap regression tests.
//!
//! - **Explicitly does NOT touch**: File validation (`validators/`), backups (`backups.rs`), or writes (`mod.rs`).

use std::path::PathBuf;

use super::{ConfigCatalogEntry, ConfigCategory, ConfigFilesManager, ConfigSyntaxKind};

mod niri_and_apps;
mod system_etc;

#[cfg(test)]
mod tests;

// Declarative builder keeping catalog definitions compact across `niri_and_apps` and `system_etc`.
#[allow(clippy::too_many_arguments)]
pub(super) fn mk_entry(
    id: &str,
    category: ConfigCategory,
    syntax: ConfigSyntaxKind,
    path: PathBuf,
    read_only: bool,
    requires_polkit: bool,
    title_zh: &str,
    title_en: &str,
    desc_zh: &str,
    desc_en: &str,
) -> ConfigCatalogEntry {
    ConfigCatalogEntry {
        id: id.to_string(),
        category,
        syntax,
        path,
        read_only,
        requires_polkit,
        exists: false,
        title_zh: title_zh.to_string(),
        title_en: title_en.to_string(),
        description_zh: desc_zh.to_string(),
        description_en: desc_en.to_string(),
    }
}

impl ConfigFilesManager {
    /// Return the categorized config catalog (`NiriModules`, `DesktopApps`, `ReadOnlySystemEtc`),
    /// dynamically discovering user dotfiles and universal `/etc` drop-in configurations.
    pub fn catalog(&self) -> Vec<ConfigCatalogEntry> {
        let mut entries = niri_and_apps::collect_niri_and_app_entries(self);
        system_etc::append_system_targets(self, &mut entries);
        system_etc::discover_system_entries(self, &mut entries);
        for entry in &mut entries {
            self.metadata_for(entry);
        }
        entries
    }

    /// Lookup of a known file must never enumerate other configuration
    /// directories. Only a dynamic /etc identifier requires discovery.
    /// Presence here is a hint. The actual read uses a pinned descriptor.
    pub(super) fn entry_for(&self, id: &str) -> Option<ConfigCatalogEntry> {
        let mut entries = if id.starts_with("etc.") {
            let mut system = Vec::new();
            system_etc::append_system_targets(self, &mut system);
            if !system.iter().any(|e| e.id == id) {
                system_etc::discover_system_entries(self, &mut system);
            }
            system
        } else {
            niri_and_apps::collect_niri_and_app_entries(self)
        };
        let pos = entries.iter().position(|e| e.id == id)?;
        let mut entry = entries.swap_remove(pos);
        self.metadata_for(&mut entry);
        Some(entry)
    }

    fn metadata_for(&self, entry: &mut ConfigCatalogEntry) {
        let target = niridesk_config::SystemTarget::from_id(&entry.id);
        entry.exists = if let Some(t) = target.filter(|t| t.is_package()) {
            self.package_root()
                .and_then(|(etc, gid)| niridesk_config::pacman::public_stamp(&etc, gid, t))
                .is_ok()
        } else {
            entry.path.is_file()
        };
        if entry.category == ConfigCategory::ReadOnlySystemEtc {
            // Discovering a readable file must never grant arbitrary root
            // write authority. Only typed, reversible targets are editable.
            let editable = target.is_some_and(|t| {
                t.path()
                    .strip_prefix("/etc/")
                    .is_some_and(|relative| entry.path == self.etc_dir.join(relative))
            });
            entry.read_only = !editable;
            entry.requires_polkit = editable;
            if !editable {
                let (zh, en) = if entry.id == "etc.zram" {
                    (
                        "压缩内存主文件只供查看。请使用独立片段修改设置。旧备份可能来自不同文件，仅供预览。",
                        "View the main file here. Edit the separate compressed swap fragment. Older backups may refer to either file.",
                    )
                } else {
                    (
                        "只读预览。当前无法对这个文件的所有指令执行安全校验和撤销。",
                        "Preview only. Safe validation and rollback are unavailable for all directives in this file.",
                    )
                };
                entry.description_zh = zh.into();
                entry.description_en = en.into();
            }
        }
    }
}
