//! Structured Fcitx5 Configuration Types & Sanitization (`fcitx5_manager::models`).
//!
//! - **What this file owns**: Pure data structures (`Fcitx5ShareInputState`, `Fcitx5HotkeyPreset`,
//!   `Fcitx5CoreConfig`, `Fcitx5UiConfig`, `Fcitx5PinyinConfig`, `ElectronWaylandImeStatus`,
//!   `Fcitx5FullState`, `Fcitx5ReadyPresetOutcome`) and their `Default` / `sanitized` impls.
//! - **Explicitly does NOT touch**: Performs no disk I/O or subprocess calls.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::input_devices::Fcitx5Diagnostics;
use crate::system_ops::SystemOpsError;

use super::discovery::{Fcitx5AvailableIm, Fcitx5InstalledPackages};
use super::ini_primitives::{
    validate_fcitx5_theme_name, validate_fcitx5_trigger_key, validate_fcitx5_value,
};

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
        let cleaned = crate::text_sanitize::sanitize_single_line(raw, usize::MAX);
        match cleaned.as_str() {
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
            // Fcitx's desktop defaults include dedicated Japanese and
            // Korean keys. Changing another field must not erase those.
            trigger_keys: vec![
                "Control+space".into(),
                "Zenkaku_Hankaku".into(),
                "Hangul".into(),
            ],
            share_input_state: Fcitx5ShareInputState::No,
            page_size: 5,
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
            validate_fcitx5_trigger_key(trimmed)?;
            if !keys.iter().any(|existing| existing == trimmed) {
                keys.push(trimmed.to_string());
                if keys.len() >= 8 {
                    break;
                }
            }
        }
        if keys.is_empty() {
            keys.push("Control+space".to_string());
        }
        Ok(Self {
            trigger_keys: keys,
            share_input_state: self.share_input_state,
            page_size: self.page_size.clamp(1, 10),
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
            theme: "default".to_string(),
            font: String::new(),
            per_screen_dpi: false,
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
            validate_fcitx5_theme_name(theme)?;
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
            // Editing local candidates must never opt a user into uploads.
            cloud_pinyin_enabled: false,
            cloud_backend: String::new(),
            fuzzy_pinyin: false,
            prediction_enabled: false,
            emoji_enabled: true,
            page_size: 7,
        }
    }
}

impl Fcitx5PinyinConfig {
    pub fn sanitized(&self) -> Result<Self, SystemOpsError> {
        // Never convert invalid input to a vendor. A disabled selector may
        // be empty: the renderer leaves the provider file untouched.
        let raw = &self.cloud_backend;
        let backend = match validate_fcitx5_value(raw, "cloud provider") {
            Err(e) if self.cloud_pinyin_enabled => return Err(e),
            Err(_) => String::new(),
            Ok(()) => match raw.trim().to_ascii_lowercase().as_str() {
                "google" => "Google".to_owned(),
                "googlecn" => "GoogleCN".to_owned(),
                "baidu" => "Baidu".to_owned(),
                _ => raw.clone(),
            },
        };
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

/// Outcome returned after applying [`super::ops::apply_fcitx5_ready_preset`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fcitx5ReadyPresetOutcome {
    pub selected_im: String,
    pub running_pid: Option<u32>,
    pub electron_flags: ElectronWaylandImeStatus,
}
