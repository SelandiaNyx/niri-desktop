//! Core `UiLocale` enum, `IntoUiLocale` trait, `tr` selectors, CJK detection, and `CopyViolation`.
//!
//! Owns runtime locale parsing (including POSIX `LC_ALL` / `LC_MESSAGES` / `LANG` fallback)
//! and lightweight const-friendly copy selection. Does NOT own the static proper-noun allowlist
//! ([`super::allowlist`]) or the full validator ([`super::validator`]).

use std::env;
use std::fmt;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Strict single-language UI locale (`zh_CN` pure Chinese vs `en_US` pure English).
///
/// Implements `AsRef<str>` returning `"zh_CN"` / `"en_US"`, enabling zero-boilerplate
/// interoperability with `niridesk_ipc::UiLocale` via [`IntoUiLocale`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum UiLocale {
    #[default]
    #[serde(rename = "zh_CN", alias = "zh_cn", alias = "zh", alias = "ZhCn")]
    ZhCn,
    #[serde(rename = "en_US", alias = "en_us", alias = "en", alias = "EnUs")]
    EnUs,
}

impl UiLocale {
    pub const ALL: [Self; 2] = [Self::ZhCn, Self::EnUs];

    pub const fn as_code(self) -> &'static str {
        match self {
            Self::ZhCn => "zh_CN",
            Self::EnUs => "en_US",
        }
    }

    pub fn try_from_code(code: &str) -> Option<Self> {
        let trimmed = code.trim();
        let base = trimmed
            .split(['.', '@'])
            .next()
            .unwrap_or(trimmed)
            .to_ascii_lowercase();
        match base.as_str() {
            "zh" | "zh_cn" | "zh-cn" | "zh_hans" | "zh-hans" | "chinese" => Some(Self::ZhCn),
            "en" | "en_us" | "en-us" | "en_gb" | "en-gb" | "c" | "posix" | "english" => {
                Some(Self::EnUs)
            }
            _ if base.starts_with("zh_") || base.starts_with("zh-") => Some(Self::ZhCn),
            _ if base.starts_with("en_") || base.starts_with("en-") => Some(Self::EnUs),
            _ => None,
        }
    }

    pub fn from_env() -> Self {
        for key in ["LC_ALL", "LC_MESSAGES", "LANG"] {
            if let Some(val) = env::var_os(key) {
                let text = val.to_string_lossy();
                if !text.trim().is_empty()
                    && let Some(parsed) = Self::try_from_code(&text)
                {
                    return parsed;
                }
            }
        }
        Self::ZhCn
    }

    pub fn from_code(code: &str) -> Self {
        let trimmed = code.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("system") {
            return Self::from_env();
        }
        Self::try_from_code(trimmed).unwrap_or(Self::ZhCn)
    }

    pub const fn is_zh(self) -> bool {
        matches!(self, Self::ZhCn)
    }

    pub const fn is_en(self) -> bool {
        matches!(self, Self::EnUs)
    }

    pub const fn toggle(self) -> Self {
        match self {
            Self::ZhCn => Self::EnUs,
            Self::EnUs => Self::ZhCn,
        }
    }

    pub const fn native_label(self) -> &'static str {
        match self {
            Self::ZhCn => "简体中文",
            Self::EnUs => "English",
        }
    }
}

impl AsRef<str> for UiLocale {
    fn as_ref(&self) -> &str {
        self.as_code()
    }
}

impl fmt::Display for UiLocale {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_code())
    }
}

/// Trait converting `niridesk_ipc::UiLocale`, `niridesk_design::UiLocale`, or `"zh_CN"`/`"en_US"`
/// strings into [`UiLocale`].
pub trait IntoUiLocale {
    fn into_ui_locale(self) -> UiLocale;
}

impl<T: AsRef<str>> IntoUiLocale for T {
    fn into_ui_locale(self) -> UiLocale {
        UiLocale::from_code(self.as_ref())
    }
}

/// Select the pure-Chinese (`zh`) or pure-English (`en`) static UI copy for `locale`.
#[inline]
pub fn tr(locale: impl IntoUiLocale, zh: &'static str, en: &'static str) -> &'static str {
    match locale.into_ui_locale() {
        UiLocale::ZhCn => zh,
        UiLocale::EnUs => en,
    }
}

/// Select borrowed pure-Chinese (`zh`) or pure-English (`en`) UI copy for `locale`.
#[inline]
pub fn tr_str<'a>(locale: impl IntoUiLocale, zh: &'a str, en: &'a str) -> &'a str {
    match locale.into_ui_locale() {
        UiLocale::ZhCn => zh,
        UiLocale::EnUs => en,
    }
}

/// Const-friendly selector for compile-time single-language copy tables.
#[inline]
pub const fn tr_const(locale: UiLocale, zh: &'static str, en: &'static str) -> &'static str {
    match locale {
        UiLocale::ZhCn => zh,
        UiLocale::EnUs => en,
    }
}

/// Return `true` if `ch` is a CJK ideograph, Kana, Hangul, or CJK fullwidth punctuation glyph.
pub const fn is_cjk_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3000..=0x303F
            | 0x3040..=0x30FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
            | 0xFE30..=0xFE4F
            | 0xFF01..=0xFF60
            | 0x20000..=0x2CEAF
    )
}

/// Return `true` if `text` contains any CJK character or CJK fullwidth punctuation.
pub fn contains_cjk(text: &str) -> bool {
    text.chars().any(is_cjk_char)
}

/// Defect classification returned by [`super::validate_single_language_copy`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CopyViolation {
    #[error("forbidden meta/report phrase '{phrase}' found in UI copy: {text:?}")]
    ForbiddenMetaPhrase { phrase: &'static str, text: String },

    #[error("CJK characters are forbidden in en_US UI copy: {text:?}")]
    CjkInEnglishCopy { text: String },

    #[error("mixed bilingual ' · ' / ' / ' concatenation forbidden in zh_CN UI copy: {text:?}")]
    BilingualConcatenation { text: String },

    #[error("non-proper-noun English word '{token}' forbidden in zh_CN UI copy: {text:?}")]
    DisallowedEnglishInChinese { token: String, text: String },
}
