//! Curated 77-App Everyday Arch Linux Store Catalog & Fast Local Pacman DB Probe (`niridesk-sys`).
//!
//! - **What this file owns**:
//!   - `CuratedAppCategory` (6 localized categories) and `CuratedAppEntry` metadata models.
//!   - The 77 curated everyday Arch Linux desktop, creative, gaming, dev, and system packages
//!     (`CURATED_APP_SPECS`: 67 official `extra`/`multilib` packages + 10 verified AUR packages),
//!     preserving canonical upstream software brand names as titles with localized descriptions.
//!   - Zero-subprocess `<5ms` installed-package scanning from `/var/lib/pacman/local`
//!     (`probe_installed_package_names_in`, `probe_curated_app_store_in`, `probe_curated_app_store`).
//! - **Explicitly does NOT touch**: Live network/repo searches (`repo_upgrade`), package install/removal
//!   commands, `pkexec` privilege elevation, or Studio GTK4 widgets.
//! - **Safety & fault-isolation boundaries**:
//!   - Never spawns `pacman` or any subprocess for status detection.
//!   - Only official Arch `core`/`extra`/`multilib` packages carry `is_aur: false`; third-party
//!     packages carry `is_aur: true` so machines without extra repos or AUR helpers degrade cleanly.
//!   - Missing or unreadable local DB directories degrade cleanly to an empty `HashSet` with all
//!     entries marked `installed: false`.

//!
//! Submodules:
//! - [`specs_core`]: Categories 1–3 (`BrowsersChat`, `FilesOffice`, `MediaGraphics` — 41 apps).
//! - [`specs_extra`]: Categories 4–6 (`GamingCompat`, `DevProductivity`, `SystemTools` — 36 apps).

mod specs_core;
mod specs_extra;

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

const PACMAN_LOCAL_DB_DIR: &str = "/var/lib/pacman/local";
const MAX_PACMAN_LOCAL_DB_ENTRIES: usize = 32_768;

/// Category taxonomy for the curated everyday Arch Linux graphical software store.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CuratedAppCategory {
    BrowsersChat,
    FilesOffice,
    MediaGraphics,
    GamingCompat,
    DevProductivity,
    SystemTools,
}

impl CuratedAppCategory {
    pub const ALL: [Self; 6] = [
        Self::BrowsersChat,
        Self::FilesOffice,
        Self::MediaGraphics,
        Self::GamingCompat,
        Self::DevProductivity,
        Self::SystemTools,
    ];

    /// Pure single-language category label (`zh_CN` or `en_US`).
    pub const fn label(self, is_zh: bool) -> &'static str {
        match self {
            Self::BrowsersChat => {
                if is_zh {
                    "浏览器与通讯"
                } else {
                    "Browsers & Chat"
                }
            }
            Self::FilesOffice => {
                if is_zh {
                    "文件与办公"
                } else {
                    "Files & Office"
                }
            }
            Self::MediaGraphics => {
                if is_zh {
                    "影音与图像"
                } else {
                    "Media & Graphics"
                }
            }
            Self::GamingCompat => {
                if is_zh {
                    "游戏与兼容层"
                } else {
                    "Gaming & Compat"
                }
            }
            Self::DevProductivity => {
                if is_zh {
                    "开发与效率"
                } else {
                    "Dev & Productivity"
                }
            }
            Self::SystemTools => {
                if is_zh {
                    "系统维护工具"
                } else {
                    "System Tools"
                }
            }
        }
    }
}

/// Curated everyday Arch package entry with canonical brand title, localized description,
/// repository origin flag (`is_aur`), and local installation status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CuratedAppEntry {
    pub package_name: String,
    pub category: CuratedAppCategory,
    pub title_zh: String,
    pub title_en: String,
    pub desc_zh: String,
    pub desc_en: String,
    pub icon_name: String,
    pub is_aur: bool,
    pub installed: bool,
}

impl CuratedAppEntry {
    pub fn title(&self, is_zh: bool) -> &str {
        if is_zh {
            &self.title_zh
        } else {
            &self.title_en
        }
    }

    pub fn desc(&self, is_zh: bool) -> &str {
        if is_zh {
            &self.desc_zh
        } else {
            &self.desc_en
        }
    }
}

pub(super) struct CuratedAppSpec {
    package_name: &'static str,
    category: CuratedAppCategory,
    title_zh: &'static str,
    title_en: &'static str,
    desc_zh: &'static str,
    desc_en: &'static str,
    icon_name: &'static str,
    is_aur: bool,
}

/// Build the curated everyday software catalog using a caller-provided set of installed package names.
pub fn curated_app_store_catalog(installed_set: &HashSet<String>) -> Vec<CuratedAppEntry> {
    specs_core::SPECS_CORE
        .iter()
        .chain(specs_extra::SPECS_EXTRA.iter())
        .map(|spec| CuratedAppEntry {
            package_name: spec.package_name.to_string(),
            category: spec.category,
            title_zh: spec.title_zh.to_string(),
            title_en: spec.title_en.to_string(),
            desc_zh: spec.desc_zh.to_string(),
            desc_en: spec.desc_en.to_string(),
            icon_name: spec.icon_name.to_string(),
            is_aur: spec.is_aur,
            installed: installed_set.contains(spec.package_name),
        })
        .collect()
}

/// Fast `<5ms`, zero-subprocess scan of installed package names from a pacman local DB directory
/// (e.g. `/var/lib/pacman/local`).
///
/// Why directory-name splitting instead of opening every `desc` file: pacman names every package
/// directory `<pkgname>-<pkgver>-<pkgrel>`, and neither `<pkgver>` nor `<pkgrel>` may contain `-`.
/// Splitting from the right twice extracts `<pkgname>` in a single `readdir` pass without 1000+ file opens.
pub fn probe_installed_package_names_in(local_db_root: &Path) -> HashSet<String> {
    let Ok(entries) = fs::read_dir(local_db_root) else {
        return HashSet::new();
    };
    let mut installed = HashSet::with_capacity(1400);
    for entry in entries.flatten().take(MAX_PACMAN_LOCAL_DB_ENTRIES) {
        if !entry.file_type().is_ok_and(|ft| ft.is_dir()) {
            continue;
        }
        let fname = entry.file_name();
        let Some(name_str) = fname.to_str() else {
            continue;
        };
        if let Some((prefix, _pkgrel)) = name_str.rsplit_once('-')
            && let Some((pkgname, _pkgver)) = prefix.rsplit_once('-')
            && !pkgname.is_empty()
        {
            installed.insert(pkgname.to_string());
        }
    }
    installed
}

/// Probe the curated everyday software catalog against an explicit pacman local DB directory.
pub fn probe_curated_app_store_in(local_db_root: &Path) -> Vec<CuratedAppEntry> {
    let installed = probe_installed_package_names_in(local_db_root);
    curated_app_store_catalog(&installed)
}

/// Probe the curated everyday software catalog against `/var/lib/pacman/local` in `<5ms` with
/// zero subprocess spawning.
pub fn probe_curated_app_store() -> Vec<CuratedAppEntry> {
    probe_curated_app_store_in(Path::new(PACMAN_LOCAL_DB_DIR))
}
