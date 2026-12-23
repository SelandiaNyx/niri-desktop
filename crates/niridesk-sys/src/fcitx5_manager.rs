//! Universal `x86_64` Arch Linux Fcitx5 Lifecycle, Bundle Installer & Granular Configuration Engine
//! (`fcitx5_manager`).
//!
//! - **What this file owns**:
//!   1. Verified official Arch `[extra]` package bundle presets ([`Fcitx5BundlePreset`]) and
//!      Polkit-authenticated installation helper ([`install_fcitx5_bundle_via_polkit`]) delegating
//!      strictly to [`crate::app_store_and_netsec::install_official_packages_via_polkit`]
//!      (`pacman -Syu --needed --noconfirm -- <pkgs>`, never partial-upgrade `-Sy`).
//!   2. Dynamic installed-package detection ([`Fcitx5InstalledPackages`],
//!      [`probe_fcitx5_installed_packages_in`]) and dynamic IM engine discovery scanning
//!      `/usr/share/fcitx5/inputmethod/*.conf` ([`Fcitx5AvailableIm`],
//!      [`scan_available_fcitx5_ims_in`]), always guaranteeing `keyboard-us` is selectable.
//!   3. Lossless structured read/patch/write (with backup into `config-backups/` before every
//!      mutation of an existing file) for:
//!      - `~/.config/fcitx5/profile` ([`save_fcitx5_profile_ims`], [`save_fcitx5_profile_ims_in`])
//!      - `~/.config/fcitx5/config` ([`Fcitx5CoreConfig`], [`save_fcitx5_core_config`])
//!      - `~/.config/fcitx5/conf/classicui.conf` ([`Fcitx5UiConfig`], [`save_fcitx5_ui_config`])
//!      - `~/.config/fcitx5/conf/pinyin.conf` & `cloudpinyin.conf` ([`Fcitx5PinyinConfig`],
//!        [`save_fcitx5_pinyin_config`])
//!      - User-level Electron/Chromium/Chrome Wayland IME flags inside an isolated marked block
//!        (`# BEGIN NIRIDESK WAYLAND IME` .. `# END NIRIDESK WAYLAND IME`) in
//!        `~/.config/{electron,chromium,chrome}-flags.conf` ([`ElectronWaylandImeStatus`],
//!        [`set_electron_wayland_ime_flags`]).
//!   4. Full state aggregation ([`Fcitx5FullState`], [`probe_fcitx5_full_state`]), safe
//!      reload-or-restart ([`reload_or_restart_fcitx5`]), and one-click ready setup
//!      ([`apply_fcitx5_ready_preset`]).
//! - **Explicitly does NOT touch**: Never modifies `/etc` directly, never executes `pacman -Sy`
//!   or `pacman -Rns`, never destroys unknown INI sections/keys or user-defined Electron flags
//!   outside the marked block, never removes existing keyboard fallback leaving the user locked
//!   out of ASCII input, and never mutates live `$HOME` inside unit tests.
//! - **Fault-isolation & safety boundaries**: Caps file reads at `256 KiB`; skips symlinks on
//!   writes via [`crate::system_ops::atomic_write_file`]; validates IM IDs, layouts, theme names,
//!   font names, and hotkey tokens against newlines/control chars/`=`; creates timestamped backups
//!   via [`crate::system_ops::create_config_backup_bytes`] prior to overwriting any existing file;
//!   and degrades gracefully when `/usr/share/fcitx5/inputmethod`, `pinyin.conf`, `fcitx5`, or
//!   `fcitx5-remote` are absent.

use std::collections::{BTreeMap, HashSet};
use std::env;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::app_store_and_netsec::{
    PackageOpOutcome, install_official_packages_via_polkit, probe_installed_package_names_in,
};
use crate::db::state_root_dir;
use crate::fs_safe::resolve_xdg_dir_private_fallback;
use crate::input_devices::{
    Fcitx5Diagnostics, probe_fcitx5_diagnostics_in, probe_fcitx5_pid_in, restart_fcitx5,
};
use crate::system_ops::{
    SystemOpsError, atomic_write_file, command_in_path, create_config_backup_bytes,
};

/// Default Arch Linux pacman local database directory.
pub const PACMAN_LOCAL_DB_ROOT: &str = "/var/lib/pacman/local";
/// Default system-wide Fcitx5 input method definition directory.
pub const FCITX5_SYSTEM_IM_DIR: &str = "/usr/share/fcitx5/inputmethod";
/// Default system-wide Fcitx5 theme directory.
pub const FCITX5_SYSTEM_THEMES_DIR: &str = "/usr/share/fcitx5/themes";
/// Isolated start marker for NiriDesk-managed Electron/Chromium Wayland IME flags.
pub const ELECTRON_IME_BEGIN_MARKER: &str = "# BEGIN NIRIDESK WAYLAND IME";
/// Isolated end marker for NiriDesk-managed Electron/Chromium Wayland IME flags.
pub const ELECTRON_IME_END_MARKER: &str = "# END NIRIDESK WAYLAND IME";

const MAX_CONFIG_FILE_BYTES: usize = 256 * 1024;
const FCITX5_REMOTE_TIMEOUT: Duration = Duration::from_secs(3);
const PROC_ROOT_PATH: &str = "/proc";

const ELECTRON_FLAGS_FILENAMES: &[&str] = &[
    "electron-flags.conf",
    "chromium-flags.conf",
    "chrome-flags.conf",
];

const ELECTRON_WAYLAND_IME_FLAGS: &[&str] = &[
    "--enable-wayland-ime",
    "--wayland-text-input-version=3",
];

const FCITX5_TRACKED_PACKAGES: &[&str] = &[
    "fcitx5",
    "fcitx5-gtk",
    "fcitx5-qt",
    "fcitx5-configtool",
    "fcitx5-chinese-addons",
    "fcitx5-pinyin-zhwiki",
    "fcitx5-rime",
    "rime-luna-pinyin",
    "fcitx5-mozc",
    "fcitx5-hangul",
];

// ============================================================================
// 1. Official Arch `[extra]` Package Bundles & Dynamic Package Detection
// ============================================================================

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

// ============================================================================
// 2. Dynamic IM Engine Discovery (`/usr/share/fcitx5/inputmethod/*.conf`)
// ============================================================================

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

fn read_bounded_utf8(path: &Path, max_bytes: usize) -> Option<String> {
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
    for dir in [user_data_root.join("fcitx5/themes"), sys_themes_dir.to_path_buf()] {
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

// ============================================================================
// 3. Structured Configuration Types & Validation
// ============================================================================

/// How Fcitx5 shares active input method state across windows/programs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fcitx5ShareInputState {
    No,
    All,
    #[default]
    Program,
}

impl Fcitx5ShareInputState {
    pub const fn as_fcitx_value(self) -> &'static str {
        match self {
            Self::No => "No",
            Self::All => "All",
            Self::Program => "Program",
        }
    }

    pub fn from_fcitx_value(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "all" | "yes" | "true" => Self::All,
            "program" | "perprogram" | "per_program" => Self::Program,
            _ => Self::No,
        }
    }
}

/// Common toggle-hotkey presets for Fcitx5 `[Hotkey/TriggerKeys]`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fcitx5HotkeyPreset {
    CtrlSpace,
    ShiftL,
    SuperSpace,
    AltShiftL,
    Custom(String),
}

impl Fcitx5HotkeyPreset {
    pub fn as_fcitx_value(&self) -> &str {
        match self {
            Self::CtrlSpace => "Control+space",
            Self::ShiftL => "Shift_L",
            Self::SuperSpace => "Super+space",
            Self::AltShiftL => "Alt+Shift_L",
            Self::Custom(s) => s.as_str(),
        }
    }

    pub fn from_fcitx_value(raw: &str) -> Self {
        let trimmed = raw.trim();
        match trimmed {
            "Control+space" | "Ctrl+space" | "Control+Space" => Self::CtrlSpace,
            "Shift_L" => Self::ShiftL,
            "Super+space" | "Super+Space" => Self::SuperSpace,
            "Alt+Shift_L" => Self::AltShiftL,
            other => Self::Custom(other.to_string()),
        }
    }
}

/// Core behavior & trigger settings stored in `~/.config/fcitx5/config`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fcitx5CoreConfig {
    pub trigger_keys: Vec<String>,
    pub share_input_state: Fcitx5ShareInputState,
    pub page_size: u8,
    pub preedit_enabled_by_default: bool,
    pub show_im_info_on_focus: bool,
    pub active_by_default: bool,
}

impl Default for Fcitx5CoreConfig {
    fn default() -> Self {
        Self {
            trigger_keys: vec!["Control+space".to_string()],
            share_input_state: Fcitx5ShareInputState::Program,
            page_size: 7,
            preedit_enabled_by_default: true,
            show_im_info_on_focus: true,
            active_by_default: false,
        }
    }
}

impl Fcitx5CoreConfig {
    pub fn sanitized(&self) -> Result<Self, SystemOpsError> {
        let mut keys = Vec::new();
        for key in &self.trigger_keys {
            let trimmed = key.trim();
            if trimmed.is_empty() {
                continue;
            }
            validate_fcitx5_value(trimmed, "trigger key")?;
            if !keys.iter().any(|existing| existing == trimmed) {
                keys.push(trimmed.to_string());
            }
        }
        if keys.is_empty() {
            keys.push("Control+space".to_string());
        }
        Ok(Self {
            trigger_keys: keys,
            share_input_state: self.share_input_state,
            page_size: self.page_size.clamp(3, 10),
            preedit_enabled_by_default: self.preedit_enabled_by_default,
            show_im_info_on_focus: self.show_im_info_on_focus,
            active_by_default: self.active_by_default,
        })
    }
}

/// Candidate window & ClassicUI appearance stored in `~/.config/fcitx5/conf/classicui.conf`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fcitx5UiConfig {
    pub vertical_candidate_list: bool,
    pub theme: String,
    pub font: String,
    pub per_screen_dpi: bool,
    pub enable_fractional_scale: bool,
    pub prefer_text_icon: bool,
    pub use_im_lang_for_text: bool,
}

impl Default for Fcitx5UiConfig {
    fn default() -> Self {
        Self {
            vertical_candidate_list: false,
            theme: "niridesk".to_string(),
            font: String::new(),
            per_screen_dpi: true,
            enable_fractional_scale: true,
            prefer_text_icon: false,
            use_im_lang_for_text: true,
        }
    }
}

impl Fcitx5UiConfig {
    pub fn sanitized(&self) -> Result<Self, SystemOpsError> {
        let theme = self.theme.trim();
        let theme_val = if theme.is_empty() {
            "default".to_string()
        } else {
            validate_fcitx5_value(theme, "classicui theme")?;
            theme.to_string()
        };
        let font = self.font.trim();
        if !font.is_empty() {
            validate_fcitx5_value(font, "classicui font")?;
        }
        Ok(Self {
            vertical_candidate_list: self.vertical_candidate_list,
            theme: theme_val,
            font: font.to_string(),
            per_screen_dpi: self.per_screen_dpi,
            enable_fractional_scale: self.enable_fractional_scale,
            prefer_text_icon: self.prefer_text_icon,
            use_im_lang_for_text: self.use_im_lang_for_text,
        })
    }
}

/// Chinese Pinyin & Cloud Pinyin settings stored in `conf/pinyin.conf` & `conf/cloudpinyin.conf`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fcitx5PinyinConfig {
    pub pinyin_available: bool,
    pub cloud_pinyin_enabled: bool,
    pub cloud_backend: String,
    pub fuzzy_pinyin: bool,
    pub prediction_enabled: bool,
    pub emoji_enabled: bool,
    pub page_size: u8,
}

impl Default for Fcitx5PinyinConfig {
    fn default() -> Self {
        Self {
            pinyin_available: false,
            cloud_pinyin_enabled: true,
            cloud_backend: "Baidu".to_string(),
            fuzzy_pinyin: false,
            prediction_enabled: false,
            emoji_enabled: true,
            page_size: 7,
        }
    }
}

impl Fcitx5PinyinConfig {
    pub fn sanitized(&self) -> Result<Self, SystemOpsError> {
        let backend = match self.cloud_backend.trim().to_ascii_lowercase().as_str() {
            "google" => "Google",
            "googlecn" => "GoogleCN",
            _ => "Baidu",
        }
        .to_string();
        Ok(Self {
            pinyin_available: self.pinyin_available,
            cloud_pinyin_enabled: self.cloud_pinyin_enabled,
            cloud_backend: backend,
            fuzzy_pinyin: self.fuzzy_pinyin,
            prediction_enabled: self.prediction_enabled,
            emoji_enabled: self.emoji_enabled,
            page_size: self.page_size.clamp(3, 10),
        })
    }
}

/// Status of NiriDesk-managed Wayland IME flags inside user-level Electron/Chromium flag files.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ElectronWaylandImeStatus {
    pub enabled: bool,
    pub electron_flags_enabled: bool,
    pub chromium_flags_enabled: bool,
    pub chrome_flags_enabled: bool,
    pub managed_paths: Vec<PathBuf>,
}

/// Aggregated read-only snapshot of Fcitx5 packages, engines, daemon health, and configs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fcitx5FullState {
    pub diagnostics: Fcitx5Diagnostics,
    pub installed_packages: Fcitx5InstalledPackages,
    pub available_ims: Vec<Fcitx5AvailableIm>,
    pub core: Fcitx5CoreConfig,
    pub ui: Fcitx5UiConfig,
    pub pinyin: Fcitx5PinyinConfig,
    pub electron_ime_flags_enabled: bool,
    pub wayland_env_ready: bool,
}

/// Outcome returned after applying [`apply_fcitx5_ready_preset`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fcitx5ReadyPresetOutcome {
    pub selected_im: String,
    pub running_pid: Option<u32>,
    pub electron_flags: ElectronWaylandImeStatus,
}

fn validate_fcitx5_token(val: &str, label: &str) -> Result<(), SystemOpsError> {
    if val.is_empty() || val.len() > 96 {
        return Err(SystemOpsError::Validation(format!(
            "invalid {label} '{val}': length must be 1..=96"
        )));
    }
    if !val
        .bytes()
        .all(|b| matches!(b, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'-' | b'.' | b':'))
    {
        return Err(SystemOpsError::Validation(format!(
            "invalid {label} '{val}': contains forbidden characters"
        )));
    }
    Ok(())
}

fn validate_fcitx5_value(val: &str, label: &str) -> Result<(), SystemOpsError> {
    if val.len() > 160 {
        return Err(SystemOpsError::Validation(format!(
            "invalid {label}: exceeds 160 bytes"
        )));
    }
    if val.chars().any(char::is_control) || val.contains('\n') || val.contains('\r') {
        return Err(SystemOpsError::Validation(format!(
            "invalid {label}: contains forbidden control characters"
        )));
    }
    Ok(())
}

fn parse_fcitx_bool(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" => Some(true),
        "false" | "0" | "no" => Some(false),
        _ => None,
    }
}

fn format_fcitx_bool(v: bool) -> &'static str {
    if v { "True" } else { "False" }
}

fn unquote_fcitx_value(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(inner) = trimmed.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        inner.replace("\\\"", "\"").replace("\\\\", "\\")
    } else {
        trimmed.to_string()
    }
}

fn format_fcitx_font_value(font: &str) -> String {
    let escaped = font.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

// ============================================================================
// 4. Lossless INI Section/Key Patcher (Preserves Comments & Unknown Keys)
// ============================================================================

/// Update (or insert) key-value pairs inside `target_section` (`""` for Fcitx5 sectionless top
/// keys) while preserving all comments, blank lines, unknown sections, and unknown keys.
fn patch_ini_section_keys(raw: &str, target_section: &str, updates: &[(&str, String)]) -> String {
    let mut lines: Vec<String> = raw.lines().map(ToOwned::to_owned).collect();
    let mut updated_keys: HashSet<&str> = HashSet::new();
    let mut current_section = String::new();
    let mut section_found = target_section.is_empty();
    let mut section_last_line: Option<usize> = None;

    for (idx, line) in lines.iter_mut().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            current_section = trimmed[1..trimmed.len() - 1].to_string();
            if current_section == target_section {
                section_found = true;
                section_last_line = Some(idx);
            }
            continue;
        }
        if current_section != target_section {
            continue;
        }
        if !trimmed.is_empty() {
            section_last_line = Some(idx);
        }
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        if let Some((k_raw, _)) = trimmed.split_once('=') {
            let key = k_raw.trim();
            if let Some(&(uk, ref new_val)) = updates.iter().find(|(uk, _)| *uk == key) {
                let replacement = format!("{uk}={new_val}");
                *line = replacement;
                updated_keys.insert(uk);
            }
        }
    }

    let missing: Vec<String> = updates
        .iter()
        .filter(|(k, _)| !updated_keys.contains(*k))
        .map(|(k, v)| format!("{k}={v}"))
        .collect();

    if !missing.is_empty() {
        if target_section.is_empty() {
            // Sectionless keys MUST appear before the first `[Section]` header.
            let insert_at = lines
                .iter()
                .position(|l| {
                    let t = l.trim();
                    t.starts_with('[') && t.ends_with(']')
                })
                .unwrap_or(lines.len());
            for (offset, entry) in missing.into_iter().enumerate() {
                lines.insert(insert_at + offset, entry);
            }
        } else if section_found {
            let insert_at = section_last_line.map_or(lines.len(), |i| i + 1);
            for (offset, entry) in missing.into_iter().enumerate() {
                lines.insert(insert_at + offset, entry);
            }
        } else {
            if !lines.is_empty() && !lines.last().is_some_and(|l| l.trim().is_empty()) {
                lines.push(String::new());
            }
            lines.push(format!("[{target_section}]"));
            lines.extend(missing);
        }
    }

    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

/// Replace the contents of a list-indexed section such as `[Hotkey/TriggerKeys]` with `0=...`,
/// `1=...` while preserving all other sections and comments verbatim.
fn replace_ini_indexed_section(raw: &str, target_section: &str, values: &[String]) -> String {
    let mut out_lines: Vec<String> = Vec::new();
    let mut in_target = false;
    let mut wrote_section = false;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            let header = &trimmed[1..trimmed.len() - 1];
            if header == target_section {
                if !wrote_section {
                    out_lines.push(format!("[{target_section}]"));
                    for (idx, val) in values.iter().enumerate() {
                        out_lines.push(format!("{idx}={val}"));
                    }
                    wrote_section = true;
                }
                in_target = true;
                continue;
            }
            in_target = false;
        }
        if !in_target {
            out_lines.push(line.to_string());
        }
    }

    if !wrote_section {
        if !out_lines.is_empty() && !out_lines.last().is_some_and(|l| l.trim().is_empty()) {
            out_lines.push(String::new());
        }
        out_lines.push(format!("[{target_section}]"));
        for (idx, val) in values.iter().enumerate() {
            out_lines.push(format!("{idx}={val}"));
        }
    }

    let mut out = out_lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

fn write_file_with_backup(
    target: &Path,
    backups_root: &Path,
    spec_id: &str,
    new_content: &str,
) -> Result<(), SystemOpsError> {
    if let Ok(meta) = fs::symlink_metadata(target) {
        if meta.file_type().is_symlink() {
            return Err(SystemOpsError::PermissionDenied(format!(
                "refusing to overwrite symlinked config file {}",
                target.display()
            )));
        }
        if meta.is_file() {
            let old_bytes = fs::read(target)?;
            if old_bytes != new_content.as_bytes() {
                create_config_backup_bytes(backups_root, spec_id, &old_bytes)?;
            } else {
                return Ok(());
            }
        }
    }
    atomic_write_file(target, new_content.as_bytes(), 0o600)?;
    Ok(())
}

// ============================================================================
// 5. Core, UI, Pinyin & Profile Parsers / Writers
// ============================================================================

/// Parse `~/.config/fcitx5/config` losslessly into [`Fcitx5CoreConfig`].
pub fn parse_fcitx5_core_config(raw: &str) -> Fcitx5CoreConfig {
    let mut cfg = Fcitx5CoreConfig::default();
    let mut trigger_map: BTreeMap<u32, String> = BTreeMap::new();
    let mut section = String::new();

    for raw_line in raw.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].to_string();
            continue;
        }
        let Some((k_raw, v_raw)) = line.split_once('=') else {
            continue;
        };
        let key = k_raw.trim();
        let val = v_raw.trim();

        if section == "Hotkey/TriggerKeys" {
            if let Ok(idx) = key.parse::<u32>()
                && !val.is_empty()
            {
                trigger_map.insert(idx, val.to_string());
            }
        } else if section == "Behavior" {
            match key {
                "ShareInputState" => cfg.share_input_state = Fcitx5ShareInputState::from_fcitx_value(val),
                "DefaultPageSize" => {
                    if let Ok(n) = val.parse::<u8>() {
                        cfg.page_size = n.clamp(3, 10);
                    }
                }
                "PreeditEnabledByDefault" => {
                    if let Some(b) = parse_fcitx_bool(val) {
                        cfg.preedit_enabled_by_default = b;
                    }
                }
                "ShowInputMethodInformation" => {
                    if let Some(b) = parse_fcitx_bool(val) {
                        cfg.show_im_info_on_focus = b;
                    }
                }
                "ActiveByDefault" => {
                    if let Some(b) = parse_fcitx_bool(val) {
                        cfg.active_by_default = b;
                    }
                }
                _ => {}
            }
        }
    }

    if !trigger_map.is_empty() {
        cfg.trigger_keys = trigger_map.into_values().collect();
    }
    cfg
}

/// Losslessly patch `~/.config/fcitx5/config` content with `cfg`.
pub fn render_fcitx5_core_config(existing: &str, cfg: &Fcitx5CoreConfig) -> Result<String, SystemOpsError> {
    let clean = cfg.sanitized()?;
    let with_keys = replace_ini_indexed_section(existing, "Hotkey/TriggerKeys", &clean.trigger_keys);
    let updates = [
        ("ActiveByDefault", format_fcitx_bool(clean.active_by_default).to_string()),
        ("ShareInputState", clean.share_input_state.as_fcitx_value().to_string()),
        ("PreeditEnabledByDefault", format_fcitx_bool(clean.preedit_enabled_by_default).to_string()),
        ("ShowInputMethodInformation", format_fcitx_bool(clean.show_im_info_on_focus).to_string()),
        ("DefaultPageSize", clean.page_size.to_string()),
    ];
    Ok(patch_ini_section_keys(&with_keys, "Behavior", &updates))
}

/// Parse `~/.config/fcitx5/conf/classicui.conf` losslessly into [`Fcitx5UiConfig`].
pub fn parse_fcitx5_ui_config(raw: &str) -> Fcitx5UiConfig {
    let mut cfg = Fcitx5UiConfig::default();
    let mut section = String::new();

    for raw_line in raw.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].to_string();
            continue;
        }
        if !section.is_empty() {
            continue;
        }
        let Some((k_raw, v_raw)) = line.split_once('=') else {
            continue;
        };
        let key = k_raw.trim();
        let val = v_raw.trim();

        match key {
            "Vertical Candidate List" => {
                if let Some(b) = parse_fcitx_bool(val) {
                    cfg.vertical_candidate_list = b;
                }
            }
            "Theme" if !val.is_empty() => cfg.theme = unquote_fcitx_value(val),
            "Font" => cfg.font = unquote_fcitx_value(val),
            "PerScreenDPI" => {
                if let Some(b) = parse_fcitx_bool(val) {
                    cfg.per_screen_dpi = b;
                }
            }
            "EnableFractionalScale" => {
                if let Some(b) = parse_fcitx_bool(val) {
                    cfg.enable_fractional_scale = b;
                }
            }
            "PreferTextIcon" => {
                if let Some(b) = parse_fcitx_bool(val) {
                    cfg.prefer_text_icon = b;
                }
            }
            "UseInputMethodLanguageToDisplayText" => {
                if let Some(b) = parse_fcitx_bool(val) {
                    cfg.use_im_lang_for_text = b;
                }
            }
            _ => {}
        }
    }
    cfg
}

/// Losslessly patch `~/.config/fcitx5/conf/classicui.conf` content with `cfg`.
pub fn render_fcitx5_ui_config(existing: &str, cfg: &Fcitx5UiConfig) -> Result<String, SystemOpsError> {
    let clean = cfg.sanitized()?;
    let mut updates = vec![
        ("Vertical Candidate List", format_fcitx_bool(clean.vertical_candidate_list).to_string()),
        ("Theme", clean.theme),
        ("PerScreenDPI", format_fcitx_bool(clean.per_screen_dpi).to_string()),
        ("EnableFractionalScale", format_fcitx_bool(clean.enable_fractional_scale).to_string()),
        ("PreferTextIcon", format_fcitx_bool(clean.prefer_text_icon).to_string()),
        (
            "UseInputMethodLanguageToDisplayText",
            format_fcitx_bool(clean.use_im_lang_for_text).to_string(),
        ),
    ];
    if !clean.font.is_empty() {
        updates.push(("Font", format_fcitx_font_value(&clean.font)));
    }
    let patched = patch_ini_section_keys(existing, "", &updates);
    if clean.font.is_empty() {
        let filtered: Vec<&str> = patched
            .lines()
            .filter(|l| {
                let t = l.trim();
                !t.starts_with("Font=") && !t.starts_with("Font ")
            })
            .collect();
        let mut out = filtered.join("\n");
        if !out.is_empty() {
            out.push('\n');
        }
        return Ok(out);
    }
    Ok(patched)
}

/// Parse `conf/pinyin.conf` and `conf/cloudpinyin.conf` into [`Fcitx5PinyinConfig`].
pub fn parse_fcitx5_pinyin_config(
    pinyin_raw: Option<&str>,
    cloud_raw: Option<&str>,
    pinyin_available: bool,
) -> Fcitx5PinyinConfig {
    let mut cfg = Fcitx5PinyinConfig {
        pinyin_available,
        ..Default::default()
    };

    if let Some(raw) = pinyin_raw {
        let mut section = String::new();
        for raw_line in raw.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                section = line[1..line.len() - 1].to_string();
                continue;
            }
            let Some((k_raw, v_raw)) = line.split_once('=') else {
                continue;
            };
            let key = k_raw.trim();
            let val = v_raw.trim();
            if section.is_empty() || section == "Pinyin" {
                match key {
                    "CloudPinyinEnabled" => {
                        if let Some(b) = parse_fcitx_bool(val) {
                            cfg.cloud_pinyin_enabled = b;
                        }
                    }
                    "FuzzyPinyin" => {
                        if let Some(b) = parse_fcitx_bool(val) {
                            cfg.fuzzy_pinyin = b;
                        }
                    }
                    "Prediction" => {
                        if let Some(b) = parse_fcitx_bool(val) {
                            cfg.prediction_enabled = b;
                        }
                    }
                    "EmojiEnabled" => {
                        if let Some(b) = parse_fcitx_bool(val) {
                            cfg.emoji_enabled = b;
                        }
                    }
                    "PageSize" => {
                        if let Ok(n) = val.parse::<u8>() {
                            cfg.page_size = n.clamp(3, 10);
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    if let Some(raw) = cloud_raw {
        for raw_line in raw.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') || line.starts_with('[') {
                continue;
            }
            if let Some((k_raw, v_raw)) = line.split_once('=')
                && k_raw.trim() == "Backend"
            {
                let v = v_raw.trim();
                if !v.is_empty() {
                    cfg.cloud_backend = v.to_string();
                }
            }
        }
    }

    cfg
}

/// Render updated `conf/pinyin.conf` and `conf/cloudpinyin.conf` contents losslessly.
pub fn render_fcitx5_pinyin_configs(
    existing_pinyin: &str,
    existing_cloud: &str,
    cfg: &Fcitx5PinyinConfig,
) -> Result<(String, String), SystemOpsError> {
    let clean = cfg.sanitized()?;
    let pinyin_updates = [
        ("PageSize", clean.page_size.to_string()),
        ("CloudPinyinEnabled", format_fcitx_bool(clean.cloud_pinyin_enabled).to_string()),
        ("FuzzyPinyin", format_fcitx_bool(clean.fuzzy_pinyin).to_string()),
        ("Prediction", format_fcitx_bool(clean.prediction_enabled).to_string()),
        ("EmojiEnabled", format_fcitx_bool(clean.emoji_enabled).to_string()),
    ];
    let pinyin_target_section = if existing_pinyin
        .lines()
        .any(|l| l.trim() == "[Pinyin]")
    {
        "Pinyin"
    } else {
        ""
    };
    let pinyin_out = patch_ini_section_keys(existing_pinyin, pinyin_target_section, &pinyin_updates);
    let cloud_updates = [("Backend", clean.cloud_backend)];
    let cloud_out = patch_ini_section_keys(existing_cloud, "", &cloud_updates);
    Ok((pinyin_out, cloud_out))
}

/// Losslessly rewrite `[Groups/0]`, `[Groups/0/Items/*]`, and `[GroupOrder]` entry `0` inside
/// `~/.config/fcitx5/profile` while preserving any additional user groups (`[Groups/1..]` and
/// non-0 `[GroupOrder]` entries) and always ensuring a `keyboard-*` fallback exists.
pub fn render_fcitx5_profile_ims(
    existing: &str,
    ims: &[String],
    default_layout: &str,
) -> Result<String, SystemOpsError> {
    let layout = if default_layout.trim().is_empty() {
        "us"
    } else {
        default_layout.trim()
    };
    validate_fcitx5_token(layout, "keyboard layout")?;

    let mut clean_ims: Vec<String> = Vec::new();
    for raw in ims {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        validate_fcitx5_token(trimmed, "input method id")?;
        if !clean_ims.iter().any(|existing_im| existing_im == trimmed) {
            clean_ims.push(trimmed.to_string());
        }
    }
    if !clean_ims.iter().any(|im| im.starts_with("keyboard-")) {
        clean_ims.insert(0, format!("keyboard-{layout}"));
    }

    let default_im = clean_ims
        .iter()
        .find(|im| !im.starts_with("keyboard-"))
        .or_else(|| clean_ims.first())
        .cloned()
        .unwrap_or_else(|| format!("keyboard-{layout}"));

    // Preserve any existing group name on `[Groups/0]` (e.g. "Default" or "默认").
    let mut group_name = "Default".to_string();
    let mut other_sections: Vec<String> = Vec::new();
    let mut extra_group_orders: Vec<String> = Vec::new();
    let mut section = String::new();
    let mut in_group0 = false;
    let mut in_group_order = false;

    for line in existing.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            section = trimmed[1..trimmed.len() - 1].to_string();
            in_group0 = section == "Groups/0" || section.starts_with("Groups/0/");
            in_group_order = section == "GroupOrder";
            if !in_group0 && !in_group_order {
                other_sections.push(line.to_string());
            }
            continue;
        }
        if section == "Groups/0" {
            if let Some((k, v)) = trimmed.split_once('=')
                && k.trim() == "Name"
                && !v.trim().is_empty()
            {
                group_name = v.trim().to_string();
            }
            continue;
        }
        if in_group0 {
            continue;
        }
        if in_group_order {
            if let Some((k, _)) = trimmed.split_once('=')
                && k.trim() != "0"
                && !trimmed.is_empty()
            {
                extra_group_orders.push(line.to_string());
            }
            continue;
        }
        if !section.is_empty() {
            other_sections.push(line.to_string());
        }
    }

    let mut out = String::new();
    out.push_str("[Groups/0]\n");
    out.push_str(&format!("Name={group_name}\n"));
    out.push_str(&format!("Default Layout={layout}\n"));
    out.push_str(&format!("DefaultIM={default_im}\n"));

    for (idx, im) in clean_ims.iter().enumerate() {
        out.push_str(&format!("\n[Groups/0/Items/{idx}]\n"));
        out.push_str(&format!("Name={im}\n"));
    }

    if !other_sections.is_empty() {
        out.push('\n');
        for line in &other_sections {
            out.push_str(line);
            out.push('\n');
        }
    }

    out.push_str("\n[GroupOrder]\n");
    out.push_str(&format!("0={group_name}\n"));
    for extra in extra_group_orders {
        out.push_str(&extra);
        out.push('\n');
    }
    Ok(out)
}

/// Save `ims` into `<config_root>/fcitx5/profile` with backup into `backups_root`.
pub fn save_fcitx5_profile_ims_in(
    config_root: &Path,
    backups_root: &Path,
    ims: &[String],
    default_layout: &str,
) -> Result<(), SystemOpsError> {
    let target = config_root.join("fcitx5/profile");
    let existing = read_bounded_utf8(&target, MAX_CONFIG_FILE_BYTES).unwrap_or_default();
    let rendered = render_fcitx5_profile_ims(&existing, ims, default_layout)?;
    write_file_with_backup(&target, backups_root, "fcitx5.profile", &rendered)
}

/// Save `ims` into `~/.config/fcitx5/profile` with backup.
pub fn save_fcitx5_profile_ims(ims: &[String], default_layout: &str) -> Result<(), SystemOpsError> {
    let config_root = resolve_xdg_dir_private_fallback("XDG_CONFIG_HOME", ".config", "config");
    let backups_root = state_root_dir().join("config-backups");
    save_fcitx5_profile_ims_in(&config_root, &backups_root, ims, default_layout)
}

/// Save [`Fcitx5CoreConfig`] into `<config_root>/fcitx5/config` with backup into `backups_root`.
pub fn save_fcitx5_core_config_in(
    config_root: &Path,
    backups_root: &Path,
    cfg: &Fcitx5CoreConfig,
) -> Result<(), SystemOpsError> {
    let target = config_root.join("fcitx5/config");
    let existing = read_bounded_utf8(&target, MAX_CONFIG_FILE_BYTES).unwrap_or_default();
    let rendered = render_fcitx5_core_config(&existing, cfg)?;
    write_file_with_backup(&target, backups_root, "fcitx5.config", &rendered)
}

/// Save [`Fcitx5CoreConfig`] into `~/.config/fcitx5/config` with backup.
pub fn save_fcitx5_core_config(cfg: &Fcitx5CoreConfig) -> Result<(), SystemOpsError> {
    let config_root = resolve_xdg_dir_private_fallback("XDG_CONFIG_HOME", ".config", "config");
    let backups_root = state_root_dir().join("config-backups");
    save_fcitx5_core_config_in(&config_root, &backups_root, cfg)
}

/// Save [`Fcitx5UiConfig`] into `<config_root>/fcitx5/conf/classicui.conf` with backup.
pub fn save_fcitx5_ui_config_in(
    config_root: &Path,
    backups_root: &Path,
    cfg: &Fcitx5UiConfig,
) -> Result<(), SystemOpsError> {
    let target = config_root.join("fcitx5/conf/classicui.conf");
    let existing = read_bounded_utf8(&target, MAX_CONFIG_FILE_BYTES).unwrap_or_default();
    let rendered = render_fcitx5_ui_config(&existing, cfg)?;
    write_file_with_backup(&target, backups_root, "fcitx5.classicui", &rendered)
}

/// Save [`Fcitx5UiConfig`] into `~/.config/fcitx5/conf/classicui.conf` with backup.
pub fn save_fcitx5_ui_config(cfg: &Fcitx5UiConfig) -> Result<(), SystemOpsError> {
    let config_root = resolve_xdg_dir_private_fallback("XDG_CONFIG_HOME", ".config", "config");
    let backups_root = state_root_dir().join("config-backups");
    save_fcitx5_ui_config_in(&config_root, &backups_root, cfg)
}

/// Save [`Fcitx5PinyinConfig`] into `conf/pinyin.conf` and `conf/cloudpinyin.conf` with backup.
pub fn save_fcitx5_pinyin_config_in(
    config_root: &Path,
    backups_root: &Path,
    cfg: &Fcitx5PinyinConfig,
) -> Result<(), SystemOpsError> {
    let pinyin_path = config_root.join("fcitx5/conf/pinyin.conf");
    let cloud_path = config_root.join("fcitx5/conf/cloudpinyin.conf");
    let existing_pinyin = read_bounded_utf8(&pinyin_path, MAX_CONFIG_FILE_BYTES).unwrap_or_default();
    let existing_cloud = read_bounded_utf8(&cloud_path, MAX_CONFIG_FILE_BYTES).unwrap_or_default();
    let (pinyin_out, cloud_out) =
        render_fcitx5_pinyin_configs(&existing_pinyin, &existing_cloud, cfg)?;
    write_file_with_backup(&pinyin_path, backups_root, "fcitx5.pinyin", &pinyin_out)?;
    write_file_with_backup(&cloud_path, backups_root, "fcitx5.cloudpinyin", &cloud_out)
}

/// Save [`Fcitx5PinyinConfig`] into `~/.config/fcitx5/conf/{pinyin,cloudpinyin}.conf` with backup.
pub fn save_fcitx5_pinyin_config(cfg: &Fcitx5PinyinConfig) -> Result<(), SystemOpsError> {
    let config_root = resolve_xdg_dir_private_fallback("XDG_CONFIG_HOME", ".config", "config");
    let backups_root = state_root_dir().join("config-backups");
    save_fcitx5_pinyin_config_in(&config_root, &backups_root, cfg)
}

// ============================================================================
// 6. Electron / Chromium / Chrome Wayland IME Flags (Isolated Marked Block)
// ============================================================================

/// Non-destructively insert, update, or remove the isolated NiriDesk Wayland IME block inside an
/// Electron/Chromium `*-flags.conf` file while preserving every other user flag and comment.
///
/// If `# BEGIN` is present without a matching `# END`, refuses destructive stripping and keeps
/// every user line intact.
pub fn patch_electron_wayland_ime_flags_text(existing: &str, enabled: bool) -> String {
    let lines: Vec<&str> = existing.lines().collect();
    let begin_idx = lines.iter().position(|l| l.trim() == ELECTRON_IME_BEGIN_MARKER);
    let end_idx = begin_idx.and_then(|b| {
        lines[b + 1..]
            .iter()
            .position(|l| l.trim() == ELECTRON_IME_END_MARKER)
            .map(|rel| b + 1 + rel)
    });

    let mut kept_lines: Vec<&str> = if let (Some(b), Some(e)) = (begin_idx, end_idx) {
        lines
            .iter()
            .enumerate()
            .filter(|(idx, _)| *idx < b || *idx > e)
            .map(|(_, l)| *l)
            .collect()
    } else if begin_idx.is_some() {
        // Unbalanced BEGIN marker without END: NEVER wipe user flags to EOF!
        if !enabled {
            return if existing.ends_with('\n') || existing.is_empty() {
                existing.to_string()
            } else {
                format!("{existing}\n")
            };
        }
        lines.into_iter().collect()
    } else {
        lines
            .into_iter()
            .filter(|l| l.trim() != ELECTRON_IME_END_MARKER)
            .collect()
    };

    // Trim trailing empty lines before conditionally appending the managed block.
    while kept_lines.last().is_some_and(|l| l.trim().is_empty()) {
        kept_lines.pop();
    }

    let mut out = kept_lines.join("\n");
    if enabled {
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(ELECTRON_IME_BEGIN_MARKER);
        out.push('\n');
        for flag in ELECTRON_WAYLAND_IME_FLAGS {
            out.push_str(flag);
            out.push('\n');
        }
        out.push_str(ELECTRON_IME_END_MARKER);
        out.push('\n');
    } else if !out.is_empty() {
        out.push('\n');
    }
    out
}

fn flags_text_has_wayland_ime(raw: &str) -> bool {
    let has_enable = raw.lines().any(|l| l.trim() == "--enable-wayland-ime");
    let has_v3 = raw
        .lines()
        .any(|l| l.trim() == "--wayland-text-input-version=3");
    has_enable && has_v3
}

/// Probe Electron/Chromium/Chrome Wayland IME flag status inside `config_root`.
pub fn probe_electron_wayland_ime_flags_in(config_root: &Path) -> ElectronWaylandImeStatus {
    let mut states = [false; 3];
    let mut managed_paths = Vec::with_capacity(ELECTRON_FLAGS_FILENAMES.len());
    for (idx, filename) in ELECTRON_FLAGS_FILENAMES.iter().enumerate() {
        let path = config_root.join(filename);
        if let Some(raw) = read_bounded_utf8(&path, MAX_CONFIG_FILE_BYTES) {
            states[idx] = flags_text_has_wayland_ime(&raw);
        }
        managed_paths.push(path);
    }
    ElectronWaylandImeStatus {
        enabled: states.iter().all(|&b| b),
        electron_flags_enabled: states[0],
        chromium_flags_enabled: states[1],
        chrome_flags_enabled: states[2],
        managed_paths,
    }
}

/// Enable or disable the isolated NiriDesk Wayland IME block across user Electron/Chromium/Chrome
/// flag files inside `config_root` (creating backups in `backups_root` before overwriting).
pub fn set_electron_wayland_ime_flags_in(
    config_root: &Path,
    backups_root: &Path,
    enabled: bool,
) -> Result<ElectronWaylandImeStatus, SystemOpsError> {
    for filename in ELECTRON_FLAGS_FILENAMES {
        let target = config_root.join(filename);
        let existing_opt = read_bounded_utf8(&target, MAX_CONFIG_FILE_BYTES);
        if !enabled && existing_opt.is_none() {
            continue;
        }
        let existing = existing_opt.unwrap_or_default();
        let patched = patch_electron_wayland_ime_flags_text(&existing, enabled);
        let spec_id = format!("fcitx5.{filename}");
        if !enabled && patched.is_empty() && existing.is_empty() {
            continue;
        }
        write_file_with_backup(&target, backups_root, &spec_id, &patched)?;
    }
    Ok(probe_electron_wayland_ime_flags_in(config_root))
}

/// Enable or disable Electron/Chromium/Chrome Wayland IME flags under `$XDG_CONFIG_HOME`.
pub fn set_electron_wayland_ime_flags(
    enabled: bool,
) -> Result<ElectronWaylandImeStatus, SystemOpsError> {
    let config_root = resolve_xdg_dir_private_fallback("XDG_CONFIG_HOME", ".config", "config");
    let backups_root = state_root_dir().join("config-backups");
    set_electron_wayland_ime_flags_in(&config_root, &backups_root, enabled)
}

// ============================================================================
// 7. Full State Probe, Safe Reload & One-Click Ready Setup
// ============================================================================

/// Collect the full Fcitx5 state inside explicit filesystem roots (100% unit-testable).
pub fn probe_fcitx5_full_state_in(
    config_root: &Path,
    proc_root: &Path,
    target_uid: Option<u32>,
    pacman_local_db_root: &Path,
    system_im_dir: &Path,
) -> Fcitx5FullState {
    let diagnostics = probe_fcitx5_diagnostics_in(config_root, proc_root, target_uid);
    let installed_packages = probe_fcitx5_installed_packages_in(pacman_local_db_root);
    let available_ims = scan_available_fcitx5_ims_in(system_im_dir);

    let core = read_bounded_utf8(&config_root.join("fcitx5/config"), MAX_CONFIG_FILE_BYTES)
        .as_deref()
        .map(parse_fcitx5_core_config)
        .unwrap_or_default();

    let ui = read_bounded_utf8(
        &config_root.join("fcitx5/conf/classicui.conf"),
        MAX_CONFIG_FILE_BYTES,
    )
    .as_deref()
    .map(parse_fcitx5_ui_config)
    .unwrap_or_default();

    let pinyin_raw = read_bounded_utf8(
        &config_root.join("fcitx5/conf/pinyin.conf"),
        MAX_CONFIG_FILE_BYTES,
    );
    let cloud_raw = read_bounded_utf8(
        &config_root.join("fcitx5/conf/cloudpinyin.conf"),
        MAX_CONFIG_FILE_BYTES,
    );
    let pinyin_available = installed_packages.fcitx5_chinese_addons
        || available_ims.iter().any(|im| im.id == "pinyin")
        || pinyin_raw.is_some();
    let pinyin = parse_fcitx5_pinyin_config(
        pinyin_raw.as_deref(),
        cloud_raw.as_deref(),
        pinyin_available,
    );

    let electron_status = probe_electron_wayland_ime_flags_in(config_root);
    let wayland_session = env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
    let xmod_fcitx = diagnostics
        .env_xmodifiers
        .as_deref()
        .is_some_and(|v| v.to_ascii_lowercase().contains("fcitx"));
    let wayland_env_ready = wayland_session && xmod_fcitx;

    Fcitx5FullState {
        diagnostics,
        installed_packages,
        available_ims,
        core,
        ui,
        pinyin,
        electron_ime_flags_enabled: electron_status.enabled,
        wayland_env_ready,
    }
}

/// Probe the live Fcitx5 full state for the current user session.
pub fn probe_fcitx5_full_state() -> Fcitx5FullState {
    let config_root = resolve_xdg_dir_private_fallback("XDG_CONFIG_HOME", ".config", "config");
    // SAFETY: `libc::geteuid()` is an infallible, thread-safe POSIX syscall.
    let euid = unsafe { libc::geteuid() };
    probe_fcitx5_full_state_in(
        &config_root,
        Path::new(PROC_ROOT_PATH),
        Some(euid),
        Path::new(PACMAN_LOCAL_DB_ROOT),
        Path::new(FCITX5_SYSTEM_IM_DIR),
    )
}

/// Reload a running `fcitx5` daemon via `fcitx5-remote -r` when active (avoiding stale-memory
/// overwrites on exit), or fall back to [`restart_fcitx5`] when stopped or `fcitx5-remote` is absent.
pub async fn reload_or_restart_fcitx5() -> Result<Option<u32>, SystemOpsError> {
    // SAFETY: `libc::geteuid()` is an infallible, thread-safe POSIX syscall.
    let euid = unsafe { libc::geteuid() };
    let running_pid = probe_fcitx5_pid_in(Path::new(PROC_ROOT_PATH), Some(euid));

    if running_pid.is_some() && command_in_path("fcitx5-remote") {
        let mut remote_cmd = Command::new("fcitx5-remote");
        remote_cmd
            .arg("-r")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let out = tokio::time::timeout(FCITX5_REMOTE_TIMEOUT, remote_cmd.output()).await;

        if let Ok(Ok(output)) = out
            && output.status.success()
        {
            return Ok(probe_fcitx5_pid_in(Path::new(PROC_ROOT_PATH), Some(euid)));
        }
    }

    restart_fcitx5().await
}

/// Write NiriDesk's recommended ready-to-type Fcitx5 profile, core, UI, and Electron Wayland IME
/// configs into explicit directories (unit-testable without spawning `fcitx5`).
pub fn apply_fcitx5_ready_preset_in(
    config_root: &Path,
    backups_root: &Path,
    prefer_rime: bool,
) -> Result<(String, ElectronWaylandImeStatus), SystemOpsError> {
    let selected_im = if prefer_rime { "rime" } else { "pinyin" }.to_string();
    let ims = vec!["keyboard-us".to_string(), selected_im.clone()];
    save_fcitx5_profile_ims_in(config_root, backups_root, &ims, "us")?;

    let core = Fcitx5CoreConfig {
        trigger_keys: vec!["Control+space".to_string()],
        share_input_state: Fcitx5ShareInputState::Program,
        page_size: 7,
        preedit_enabled_by_default: true,
        show_im_info_on_focus: true,
        active_by_default: false,
    };
    save_fcitx5_core_config_in(config_root, backups_root, &core)?;

    // Preserve any user-chosen ClassicUI font while standardizing crisp Wayland DPI + theme defaults.
    let existing_ui = read_bounded_utf8(
        &config_root.join("fcitx5/conf/classicui.conf"),
        MAX_CONFIG_FILE_BYTES,
    )
    .as_deref()
    .map(parse_fcitx5_ui_config)
    .unwrap_or_default();
    let ui = Fcitx5UiConfig {
        vertical_candidate_list: false,
        theme: "niridesk".to_string(),
        font: existing_ui.font,
        per_screen_dpi: true,
        enable_fractional_scale: true,
        prefer_text_icon: false,
        use_im_lang_for_text: true,
    };
    save_fcitx5_ui_config_in(config_root, backups_root, &ui)?;

    let electron_flags = set_electron_wayland_ime_flags_in(config_root, backups_root, true)?;
    Ok((selected_im, electron_flags))
}

/// One-click ready setup: configures profile (`keyboard-us` + `rime` or `pinyin`), sane core/UI
/// defaults, enables Electron Wayland IME flags, and reloads or starts `fcitx5`.
pub async fn apply_fcitx5_ready_preset(
    prefer_rime: bool,
) -> Result<Fcitx5ReadyPresetOutcome, SystemOpsError> {
    let config_root = resolve_xdg_dir_private_fallback("XDG_CONFIG_HOME", ".config", "config");
    let backups_root = state_root_dir().join("config-backups");
    let (selected_im, electron_flags) = tokio::task::spawn_blocking(move || {
        apply_fcitx5_ready_preset_in(&config_root, &backups_root, prefer_rime)
    })
    .await
    .map_err(|err| SystemOpsError::CommandFailed(format!("fcitx5 preset task failed: {err}")))??;

    let running_pid = if command_in_path("fcitx5") {
        reload_or_restart_fcitx5().await.ok().flatten()
    } else {
        None
    };

    Ok(Fcitx5ReadyPresetOutcome {
        selected_im,
        running_pid,
        electron_flags,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system_ops::create_unique_stage_dir;

    #[test]
    fn bundle_presets_contain_verified_official_packages() {
        for preset in Fcitx5BundlePreset::ALL {
            let pkgs = preset.packages();
            assert!(pkgs.contains(&"fcitx5"));
            assert!(pkgs.contains(&"fcitx5-gtk"));
            assert!(pkgs.contains(&"fcitx5-qt"));
            assert!(pkgs.contains(&"fcitx5-configtool"));
        }
        assert!(Fcitx5BundlePreset::ChinesePinyin.packages().contains(&"fcitx5-chinese-addons"));
        assert!(Fcitx5BundlePreset::ChinesePinyin.packages().contains(&"fcitx5-pinyin-zhwiki"));
        assert!(Fcitx5BundlePreset::ChineseRime.packages().contains(&"fcitx5-rime"));
        assert!(Fcitx5BundlePreset::ChineseRime.packages().contains(&"rime-luna-pinyin"));
        assert!(Fcitx5BundlePreset::JapaneseMozc.packages().contains(&"fcitx5-mozc"));
        assert!(Fcitx5BundlePreset::KoreanHangul.packages().contains(&"fcitx5-hangul"));
    }

    #[test]
    fn scan_available_ims_reads_conf_and_guarantees_keyboard_us() {
        let stage = create_unique_stage_dir("fcitx5-ims").unwrap();
        let missing = scan_available_fcitx5_ims_in(&stage.0.join("does-not-exist"));
        assert_eq!(missing.len(), 1);
        assert_eq!(missing[0].id, "keyboard-us");

        fs::write(
            stage.0.join("rime.conf"),
            "[InputMethod]\nName=Rime\nName[zh_CN]=中州韵\nLangCode=zh\nAddon=rime\nIcon=fcitx-rime\n",
        )
        .unwrap();
        fs::write(
            stage.0.join("pinyin.conf"),
            "[InputMethod]\nName=Pinyin\nName[zh_CN]=拼音\nLangCode=zh_CN\nAddon=pinyin\n",
        )
        .unwrap();

        let ims = scan_available_fcitx5_ims_in(&stage.0);
        assert_eq!(ims[0].id, "keyboard-us");
        let rime = ims.iter().find(|i| i.id == "rime").unwrap();
        assert_eq!(rime.name_zh_cn.as_deref(), Some("中州韵"));
        assert_eq!(rime.lang_code, "zh");
        assert_eq!(rime.addon, "rime");
        assert_eq!(rime.icon.as_deref(), Some("fcitx-rime"));
        assert!(ims.iter().any(|i| i.id == "pinyin"));
    }

    #[test]
    fn core_and_ui_config_patchers_preserve_unknown_sections_and_keys() {
        let core_existing = "[Hotkey/EnumerateGroupForwardKeys]\n0=Super+space\n\n[Hotkey/TriggerKeys]\n0=Zenkaku_Hankaku\n1=Hangul\n\n[Behavior]\nCustomUnknown=KeepMe\nShareInputState=No\nDefaultPageSize=5\n";
        let core_cfg = Fcitx5CoreConfig {
            trigger_keys: vec!["Control+space".into()],
            share_input_state: Fcitx5ShareInputState::Program,
            page_size: 9,
            preedit_enabled_by_default: true,
            show_im_info_on_focus: false,
            active_by_default: false,
        };
        let core_out = render_fcitx5_core_config(core_existing, &core_cfg).unwrap();
        assert!(core_out.contains("0=Super+space"));
        assert!(core_out.contains("CustomUnknown=KeepMe"));
        assert!(!core_out.contains("Zenkaku_Hankaku"));
        let reparsed_core = parse_fcitx5_core_config(&core_out);
        assert_eq!(reparsed_core, core_cfg);

        let ui_existing = "DarkTheme=my-dark\nTheme=old\nVertical Candidate List=True\n";
        let ui_cfg = Fcitx5UiConfig {
            vertical_candidate_list: false,
            theme: "niridesk".into(),
            font: "JetBrainsMono Nerd Font 11".into(),
            per_screen_dpi: true,
            enable_fractional_scale: true,
            prefer_text_icon: false,
            use_im_lang_for_text: true,
        };
        let ui_out = render_fcitx5_ui_config(ui_existing, &ui_cfg).unwrap();
        assert!(ui_out.contains("DarkTheme=my-dark"));
        assert_eq!(parse_fcitx5_ui_config(&ui_out), ui_cfg);
    }

    #[test]
    fn pinyin_config_roundtrip_preserves_fuzzy_section() {
        let existing_pinyin = "PageSize=5\nCloudPinyinEnabled=False\n\n[Fuzzy]\nC_CH=True\n";
        let existing_cloud = "MinimumPinyinLength=4\nBackend=Google\n";
        let cfg = Fcitx5PinyinConfig {
            pinyin_available: true,
            cloud_pinyin_enabled: true,
            cloud_backend: "Baidu".into(),
            fuzzy_pinyin: true,
            prediction_enabled: true,
            emoji_enabled: false,
            page_size: 8,
        };
        let (p_out, c_out) =
            render_fcitx5_pinyin_configs(existing_pinyin, existing_cloud, &cfg).unwrap();
        assert!(p_out.contains("[Fuzzy]\nC_CH=True"));
        assert!(c_out.contains("MinimumPinyinLength=4"));
        assert!(c_out.contains("Backend=Baidu"));
        let parsed = parse_fcitx5_pinyin_config(Some(&p_out), Some(&c_out), true);
        assert_eq!(parsed, cfg);
    }

    #[test]
    fn profile_writer_always_keeps_keyboard_fallback_and_extra_groups() {
        let existing = "[Groups/0]\nName=默认\nDefault Layout=us\nDefaultIM=rime\n\n[Groups/0/Items/0]\nName=rime\n\n[Groups/1]\nName=Work\nDefault Layout=us\nDefaultIM=keyboard-us\n\n[GroupOrder]\n0=默认\n1=Work\n";
        let out = render_fcitx5_profile_ims(existing, &["pinyin".into()], "us").unwrap();
        assert!(out.contains("Name=默认"));
        assert!(out.contains("Name=keyboard-us"));
        assert!(out.contains("Name=pinyin"));
        assert!(out.contains("DefaultIM=pinyin"));
        assert!(out.contains("[Groups/1]\nName=Work"));
        assert!(out.contains("1=Work"));
        let summary = crate::input_devices::parse_fcitx5_profile(&out);
        assert_eq!(summary.configured_ims, vec!["keyboard-us", "pinyin"]);
    }

    #[test]
    fn electron_wayland_ime_flags_block_is_isolated_and_reversible() {
        let stage = create_unique_stage_dir("fcitx5-electron").unwrap();
        let cfg = stage.0.join("config");
        let bak = stage.0.join("backups");
        fs::create_dir_all(&cfg).unwrap();
        fs::write(
            cfg.join("electron-flags.conf"),
            "--enable-features=UseOzonePlatform\n--ozone-platform-hint=auto\n",
        )
        .unwrap();

        let on = set_electron_wayland_ime_flags_in(&cfg, &bak, true).unwrap();
        assert!(on.enabled);
        let text_on = fs::read_to_string(cfg.join("electron-flags.conf")).unwrap();
        assert!(text_on.contains("--enable-features=UseOzonePlatform"));
        assert!(text_on.contains(ELECTRON_IME_BEGIN_MARKER));
        assert!(text_on.contains("--enable-wayland-ime"));
        assert!(text_on.contains("--wayland-text-input-version=3"));
        assert!(bak.join("fcitx5_electron-flags_conf").is_dir());

        let off = set_electron_wayland_ime_flags_in(&cfg, &bak, false).unwrap();
        assert!(!off.enabled);
        let text_off = fs::read_to_string(cfg.join("electron-flags.conf")).unwrap();
        assert!(text_off.contains("--enable-features=UseOzonePlatform"));
        assert!(!text_off.contains(ELECTRON_IME_BEGIN_MARKER));
        assert!(!text_off.contains("--enable-wayland-ime"));
    }

    #[test]
    fn ready_preset_and_full_state_work_in_isolated_temp_dirs() {
        let stage = create_unique_stage_dir("fcitx5-preset").unwrap();
        let cfg = stage.0.join("config");
        let bak = stage.0.join("backups");
        let proc_root = stage.0.join("proc");
        let db_root = stage.0.join("pacman-local");
        let im_dir = stage.0.join("inputmethod");
        fs::create_dir_all(&proc_root).unwrap();
        fs::create_dir_all(db_root.join("fcitx5-5.1.12-1")).unwrap();
        fs::create_dir_all(db_root.join("fcitx5-rime-5.1.10-1")).unwrap();
        fs::create_dir_all(&im_dir).unwrap();
        fs::write(
            im_dir.join("rime.conf"),
            "[InputMethod]\nName=Rime\nLangCode=zh\nAddon=rime\n",
        )
        .unwrap();

        let (selected, electron) = apply_fcitx5_ready_preset_in(&cfg, &bak, true).unwrap();
        assert_eq!(selected, "rime");
        assert!(electron.enabled);

        let state = probe_fcitx5_full_state_in(&cfg, &proc_root, Some(1000), &db_root, &im_dir);
        assert!(state.installed_packages.fcitx5);
        assert!(state.installed_packages.fcitx5_rime);
        assert_eq!(state.diagnostics.profile.configured_ims, vec!["keyboard-us", "rime"]);
        assert_eq!(state.core.trigger_keys, vec!["Control+space"]);
        assert_eq!(state.core.share_input_state, Fcitx5ShareInputState::Program);
        assert_eq!(state.core.page_size, 7);
        assert_eq!(state.ui.theme, "niridesk");
        assert!(state.ui.per_screen_dpi);
        assert!(state.ui.enable_fractional_scale);
        assert!(state.electron_ime_flags_enabled);
    }

    #[test]
    fn validation_rejects_control_chars_and_invalid_tokens() {
        assert!(render_fcitx5_profile_ims("", &["bad\nim".into()], "us").is_err());
        assert!(render_fcitx5_profile_ims("", &["pinyin".into()], "us;bad").is_err());
        let bad_ui = Fcitx5UiConfig {
            theme: "evil\nKey=Val".into(),
            ..Default::default()
        };
        assert!(render_fcitx5_ui_config("", &bad_ui).is_err());
    }
}
