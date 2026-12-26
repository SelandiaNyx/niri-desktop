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
    let exists = path.is_file();
    ConfigCatalogEntry {
        id: id.to_string(),
        category,
        syntax,
        path,
        read_only,
        requires_polkit,
        exists,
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
        system_etc::append_system_etc_entries(self, &mut entries);
        entries
    }
}
