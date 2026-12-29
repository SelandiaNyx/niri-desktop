//! Structured persistence for `~/.local/state/niridesk/language.json`.
//!
//! - **What this file owns**: [`LanguageConfigFile`], locale normalization, independent clock
//!   timezone resolution and bounded reads. Only LanguageDocument writes preferences.
//! - **Managed paths & protocols**: `$XDG_STATE_HOME/niridesk/language.json` (`0o600`).
//! - **Explicitly does NOT own**: `appearance.json` (`appearance.rs`) or OS-level timezone
//!   inspection/switching (`timezone.rs`).
//! - **Safety invariants**: Reads via `fs_safe::read_bytes_bounded_strict` (256 KiB cap,
//!   `O_NOFOLLOW`), validates `clock_timezone` via `is_valid_iana_timezone` (falling back to
//!   system timezone sync if invalid), and writes atomically with `0o600` permissions.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

mod document;
pub use document::LanguageDocument;

#[cfg(test)]
use super::super::kdl_helpers::has_control_or_bidi;
use super::timezone::is_valid_iana_timezone;
use crate::db::state_root_dir;
use crate::system_ops::default_true_val;

/// Structured reader/writer for `~/.local/state/niridesk/language.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LanguageConfigFile {
    #[serde(default = "default_zh_locale")]
    pub ui_language: String,
    #[serde(default)]
    pub session_locale: String,
    #[serde(default = "default_true_val")]
    pub clock_sync_system_tz: bool,
    #[serde(default)]
    pub clock_timezone: String,
}

fn default_zh_locale() -> String {
    "zh_CN".to_string()
}

impl Default for LanguageConfigFile {
    fn default() -> Self {
        Self {
            ui_language: default_zh_locale(),
            session_locale: String::new(),
            clock_sync_system_tz: true,
            clock_timezone: String::new(),
        }
    }
}

#[cfg(test)]
fn normalize_ui_language(raw: &str) -> &'static str {
    let trimmed = raw.trim_matches([' ', '\t']);
    // Reject Bidi/control chars rather than stripping them so payloads like `"en\u{202E}"`
    // fall back to `"zh_CN"` instead of collapsing into `"en_US"`.
    if has_control_or_bidi(trimmed) {
        return "zh_CN";
    }
    let bytes = trimmed.as_bytes();
    let is_en = bytes.len() >= 2
        && bytes[..2].eq_ignore_ascii_case(b"en")
        && (bytes.len() == 2 || matches!(bytes[2], b'_' | b'-'));
    if is_en { "en_US" } else { "zh_CN" }
}

impl LanguageConfigFile {
    pub fn default_path() -> PathBuf {
        state_root_dir().join("language.json")
    }

    pub fn load_from(path: &Path) -> Self {
        crate::fs_safe::read_bytes_bounded_strict(path, 256 * 1024, true)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    /// Return the active independent clock IANA timezone when `clock_sync_system_tz` is `false`
    /// and `clock_timezone` is a valid installed IANA timezone identifier.
    pub fn effective_clock_timezone(&self) -> Option<&str> {
        if self.clock_sync_system_tz {
            return None;
        }
        let tz = self.clock_timezone.trim_matches(' ');
        if !tz.is_empty() && is_valid_iana_timezone(tz) {
            Some(tz)
        } else {
            None
        }
    }

    /// Legacy whole-file encoder for compatibility fixtures only. It must
    /// never be used by applications to replace a manually edited file.
    #[cfg(test)]
    pub(super) fn save_to(&self, path: &Path) -> Result<(), crate::SystemOpsError> {
        let normalized = normalize_ui_language(&self.ui_language);
        let clean_tz = self.clock_timezone.trim();
        let valid_tz = if !clean_tz.is_empty() && is_valid_iana_timezone(clean_tz) {
            clean_tz.to_string()
        } else {
            String::new()
        };
        let raw_locale = self.session_locale.trim();
        let session_locale = if raw_locale.len() <= 64
            && !raw_locale.starts_with('-')
            && raw_locale
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '@'))
        {
            raw_locale.to_string()
        } else {
            String::new()
        };
        let clean = Self {
            ui_language: normalized.to_string(),
            session_locale,
            clock_sync_system_tz: self.clock_sync_system_tz || valid_tz.is_empty(),
            clock_timezone: valid_tz,
        };
        let mut bytes = serde_json::to_vec_pretty(&clean)?;
        bytes.push(b'\n');
        crate::fs_safe::atomic_write_bytes_strict(path, &bytes, 0o600, true)?;
        Ok(())
    }
}
