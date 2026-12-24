//! Fcitx5 Official Arch `[extra]` Bundles, Package Probe & IM/Theme Discovery
//! (`fcitx5_manager::discovery`).
//!
//! - **What this file owns**: Bundle presets, Polkit-authenticated `pacman -Syu --needed`
//!   installation delegation, pacman local DB inspection, `/usr/share/fcitx5/inputmethod/*.conf`
//!   discovery (always guaranteeing `keyboard-us`), and theme directory enumeration.
//! - **Explicitly does NOT touch**: Never executes `pacman -Sy` or `pacman -Rns`, never follows
//!   symlinks during config reads, and degrades cleanly when Fcitx5 directories are absent.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::app_store_and_netsec::{
    PackageOpOutcome, install_official_packages_via_polkit, probe_installed_package_names_in,
};
use crate::fs_safe::resolve_xdg_dir_private_fallback;
use crate::system_ops::SystemOpsError;

use super::ini_primitives::{validate_fcitx5_token, validate_fcitx5_value};
use super::{
    FCITX5_SYSTEM_IM_DIR, FCITX5_SYSTEM_THEMES_DIR, FCITX5_TRACKED_PACKAGES,
    MAX_CONFIG_FILE_BYTES, PACMAN_LOCAL_DB_ROOT,
};

/// Verified official Arch Linux `[extra]` package bundles for common Fcitx5 setups.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fcitx5BundlePreset {
    ChinesePinyin,
    ChineseRime,
    JapaneseMozc,
    KoreanHangul,
}

impl Fcitx5BundlePreset {
    pub const ALL: [Self; 4] = [
        Self::ChinesePinyin,
        Self::ChineseRime,
        Self::JapaneseMozc,
        Self::KoreanHangul,
    ];

    /// Stable machine identifier used in IPC/state.
    pub const fn slug(self) -> &'static str {
        match self {
            Self::ChinesePinyin => "chinese_pinyin",
            Self::ChineseRime => "chinese_rime",
            Self::JapaneseMozc => "japanese_mozc",
            Self::KoreanHangul => "korean_hangul",
        }
    }

    /// Concise human-readable bundle name.
    pub const fn label(self) -> &'static str {
        match self {
            Self::ChinesePinyin => "Chinese Pinyin",
            Self::ChineseRime => "Chinese Rime",
            Self::JapaneseMozc => "Japanese Mozc",
            Self::KoreanHangul => "Korean Hangul",
        }
    }

    /// Official Arch `[extra]` package names required by this bundle.
    pub const fn packages(self) -> &'static [&'static str] {
        match self {
            Self::ChinesePinyin => &[
                "fcitx5",
                "fcitx5-gtk",
                "fcitx5-qt",
                "fcitx5-configtool",
                "fcitx5-chinese-addons",
                "fcitx5-pinyin-zhwiki",
            ],
            Self::ChineseRime => &[
                "fcitx5",
                "fcitx5-gtk",
                "fcitx5-qt",
                "fcitx5-configtool",
                "fcitx5-rime",
                "rime-luna-pinyin",
            ],
            Self::JapaneseMozc => &[
                "fcitx5",
                "fcitx5-gtk",
                "fcitx5-qt",
                "fcitx5-configtool",
                "fcitx5-mozc",
            ],
            Self::KoreanHangul => &[
                "fcitx5",
                "fcitx5-gtk",
                "fcitx5-qt",
                "fcitx5-configtool",
                "fcitx5-hangul",
            ],
        }
    }
}

/// Install an official Fcitx5 package bundle via Polkit (`pacman -Syu --needed --noconfirm --`).
pub async fn install_fcitx5_bundle_via_polkit(
    preset: Fcitx5BundlePreset,
) -> Result<PackageOpOutcome, SystemOpsError> {
    let packages: Vec<String> = preset
        .packages()
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    install_official_packages_via_polkit(&packages).await
}

/// Installation presence of core Fcitx5 packages and language engines.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fcitx5InstalledPackages {
    pub fcitx5: bool,
    pub fcitx5_gtk: bool,
    pub fcitx5_qt: bool,
    pub fcitx5_configtool: bool,
    pub fcitx5_chinese_addons: bool,
    pub fcitx5_pinyin_zhwiki: bool,
    pub fcitx5_rime: bool,
    pub rime_luna_pinyin: bool,
    pub fcitx5_mozc: bool,
    pub fcitx5_hangul: bool,
    pub all_installed: Vec<String>,
}

impl Fcitx5InstalledPackages {
    /// Return `true` when every package required by `preset` is installed.
    pub fn is_bundle_installed(&self, preset: Fcitx5BundlePreset) -> bool {
        preset
            .packages()
            .iter()
            .all(|pkg| self.all_installed.iter().any(|p| p == pkg))
    }
}

/// Probe Fcitx5-related package installation status from an explicit pacman local DB root.
pub fn probe_fcitx5_installed_packages_in(local_db_root: &Path) -> Fcitx5InstalledPackages {
    let db = probe_installed_package_names_in(local_db_root);
    let mut all_installed = Vec::new();
    for &pkg in FCITX5_TRACKED_PACKAGES {
        if db.contains(pkg) {
            all_installed.push(pkg.to_string());
        }
    }
    Fcitx5InstalledPackages {
        fcitx5: db.contains("fcitx5"),
        fcitx5_gtk: db.contains("fcitx5-gtk"),
        fcitx5_qt: db.contains("fcitx5-qt"),
        fcitx5_configtool: db.contains("fcitx5-configtool"),
        fcitx5_chinese_addons: db.contains("fcitx5-chinese-addons"),
        fcitx5_pinyin_zhwiki: db.contains("fcitx5-pinyin-zhwiki"),
        fcitx5_rime: db.contains("fcitx5-rime"),
        rime_luna_pinyin: db.contains("rime-luna-pinyin"),
        fcitx5_mozc: db.contains("fcitx5-mozc"),
        fcitx5_hangul: db.contains("fcitx5-hangul"),
        all_installed,
    }
}

/// Probe Fcitx5-related package installation status from `/var/lib/pacman/local`.
pub fn probe_fcitx5_installed_packages() -> Fcitx5InstalledPackages {
    probe_fcitx5_installed_packages_in(Path::new(PACMAN_LOCAL_DB_ROOT))
}

/// Available Fcitx5 input method discovered from `/usr/share/fcitx5/inputmethod/*.conf`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fcitx5AvailableIm {
    pub id: String,
    pub name: String,
    pub name_zh_cn: Option<String>,
    pub lang_code: String,
    pub addon: String,
    pub icon: Option<String>,
}

impl Fcitx5AvailableIm {
    /// Return the built-in US English keyboard fallback entry.
    pub fn keyboard_us() -> Self {
        Self {
            id: "keyboard-us".to_string(),
            name: "Keyboard - English (US)".to_string(),
            name_zh_cn: Some("键盘 - 英语（美国）".to_string()),
            lang_code: "en".to_string(),
            addon: "keyboard".to_string(),
            icon: Some("input-keyboard".to_string()),
        }
    }
}

pub(super) fn read_bounded_utf8(path: &Path, max_bytes: usize) -> Option<String> {
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return None;
    }
    let file = fs::File::open(path).ok()?;
    let mut buf = Vec::new();
    file.take((max_bytes + 1) as u64)
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() > max_bytes {
        buf.truncate(max_bytes);
    }
    String::from_utf8(buf).ok()
}

fn parse_input_method_conf(id: &str, raw: &str) -> Option<Fcitx5AvailableIm> {
    let mut in_section = false;
    let mut name: Option<String> = None;
    let mut name_zh_cn: Option<String> = None;
    let mut lang_code = String::new();
    let mut addon = String::new();
    let mut icon: Option<String> = None;

    for raw_line in raw.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_section = &line[1..line.len() - 1] == "InputMethod";
            continue;
        }
        if !in_section {
            continue;
        }
        let Some((k_raw, v_raw)) = line.split_once('=') else {
            continue;
        };
        let key = k_raw.trim();
        let val = v_raw.trim();
        if val.is_empty() {
            continue;
        }
        match key {
            "Name" => name = Some(val.to_string()),
            "Name[zh_CN]" => name_zh_cn = Some(val.to_string()),
            "LangCode" => lang_code = val.to_string(),
            "Addon" => addon = val.to_string(),
            "Icon" => icon = Some(val.to_string()),
            _ => {}
        }
    }

    Some(Fcitx5AvailableIm {
        id: id.to_string(),
        name: name.unwrap_or_else(|| id.to_string()),
        name_zh_cn,
        lang_code,
        addon,
        icon,
    })
}

/// Discover installed Fcitx5 IM engines inside `im_dir`, always ensuring `keyboard-us` is present.
pub fn scan_available_fcitx5_ims_in(im_dir: &Path) -> Vec<Fcitx5AvailableIm> {
    let mut found: BTreeMap<String, Fcitx5AvailableIm> = BTreeMap::new();
    found.insert("keyboard-us".to_string(), Fcitx5AvailableIm::keyboard_us());

    if let Ok(entries) = fs::read_dir(im_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("conf") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            if validate_fcitx5_token(stem, "input method id").is_err() {
                continue;
            }
            let Some(raw) = read_bounded_utf8(&path, MAX_CONFIG_FILE_BYTES) else {
                continue;
            };
            if let Some(im) = parse_input_method_conf(stem, &raw) {
                found.insert(im.id.clone(), im);
            }
        }
    }

    let mut list: Vec<Fcitx5AvailableIm> = found.into_values().collect();
    list.sort_by(|a, b| {
        let a_kbd = a.id.starts_with("keyboard-");
        let b_kbd = b.id.starts_with("keyboard-");
        b_kbd
            .cmp(&a_kbd)
            .then_with(|| a.id.cmp(&b.id))
    });
    list
}

/// Discover installed Fcitx5 IM engines from `/usr/share/fcitx5/inputmethod`.
pub fn scan_available_fcitx5_ims() -> Vec<Fcitx5AvailableIm> {
    scan_available_fcitx5_ims_in(Path::new(FCITX5_SYSTEM_IM_DIR))
}

/// Discover available Fcitx5 classicui theme names across user and system theme directories.
pub fn scan_available_fcitx5_themes_in(user_data_root: &Path, sys_themes_dir: &Path) -> Vec<String> {
    let mut names = HashSet::new();
    for dir in [
        user_data_root.join("fcitx5/themes"),
        sys_themes_dir.to_path_buf(),
    ] {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() || !path.join("theme.conf").is_file() {
                continue;
            }
            if let Some(name) = path.file_name().and_then(|s| s.to_str())
                && validate_fcitx5_value(name, "theme name").is_ok()
            {
                names.insert(name.to_string());
            }
        }
    }
    let mut sorted: Vec<String> = names.into_iter().collect();
    sorted.sort();
    sorted
}

/// Discover available Fcitx5 themes using XDG data dir and `/usr/share/fcitx5/themes`.
pub fn scan_available_fcitx5_themes() -> Vec<String> {
    let data_root = resolve_xdg_dir_private_fallback("XDG_DATA_HOME", ".local/share", "data");
    scan_available_fcitx5_themes_in(&data_root, Path::new(FCITX5_SYSTEM_THEMES_DIR))
}
