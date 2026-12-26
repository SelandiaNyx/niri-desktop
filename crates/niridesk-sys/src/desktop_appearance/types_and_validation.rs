//! Desktop Appearance Data Types, Validators & XDG Path Resolution
//! (`desktop_appearance::types_and_validation`).
//!
//! - **What this file owns**: Snapshot/outcome structs, strict validation for font families,
//!   theme IDs, point sizes, and cursor sizes, and XDG directory resolvers.
//! - **Explicitly does NOT touch**: Performs no subprocess execution or file writes.

use std::env;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::system_ops::SystemOpsError;

/// Canonical 17 Unicode Bidi override/isolate marks and invisible zero-width format characters.
pub(super) fn is_bidi_or_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Strip ASCII/Unicode control chars (including `\r`, `\n`, `\0`, ESC) and the canonical 17
/// Unicode Bidi/invisible format chars, then trim surrounding whitespace.
pub(super) fn sanitize_appearance_text(raw: &str) -> String {
    raw.chars()
        .filter(|&c| !c.is_control() && !is_bidi_or_format_char(c))
        .collect::<String>()
        .trim()
        .to_string()
}

fn is_clean_abs_dir(p: &std::path::Path) -> bool {
    p.is_absolute()
        && p.to_str()
            .is_some_and(|s| !s.chars().any(|c| c.is_control() || is_bidi_or_format_char(c)))
}

/// Fontconfig-discovered font families partitioned into UI proportional, monospace, and Nerd Fonts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FontCatalogSnapshot {
    pub fontconfig_available: bool,
    pub ui_fonts: Vec<String>,
    pub mono_fonts: Vec<String>,
    pub all_fonts: Vec<String>,
    pub nerd_fonts: Vec<String>,
    pub has_nerd_font: bool,
}

/// Discovered XDG icon theme directory (`index.theme` with non-empty `Directories=`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IconThemeInfo {
    pub id: String,
    pub display_name: String,
    pub comment: Option<String>,
    pub hidden: bool,
    pub path: PathBuf,
}

/// Discovered XDG/XCursor theme directory containing a `cursors/` subdirectory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CursorThemeInfo {
    pub id: String,
    pub display_name: String,
    pub comment: Option<String>,
    pub path: PathBuf,
}

/// Managed appearance keys parsed from `gtk-3.0/settings.ini` or `gtk-4.0/settings.ini`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GtkAppearanceSettings {
    pub font_name: Option<String>,
    pub icon_theme_name: Option<String>,
    pub cursor_theme_name: Option<String>,
    pub cursor_theme_size: Option<u32>,
}

/// Complete read-only desktop appearance snapshot (fonts, icon/cursor themes, GTK & Niri active values).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopAppearanceSnapshot {
    pub fonts: FontCatalogSnapshot,
    pub icon_themes: Vec<IconThemeInfo>,
    pub cursor_themes: Vec<CursorThemeInfo>,
    pub gtk3_settings: GtkAppearanceSettings,
    pub gtk4_settings: GtkAppearanceSettings,
    pub effective_ui_font_family: String,
    pub effective_ui_font_size_pt: u32,
    pub effective_mono_font_family: String,
    pub effective_mono_font_size_pt: u32,
    pub effective_icon_theme: String,
    pub effective_cursor_theme: String,
    pub effective_cursor_size: u32,
    pub gsettings_available: bool,
    pub gsettings_monospace_font: Option<String>,
}

/// Per-target outcome returned after applying a font, icon theme, or cursor setting.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DesktopAppearanceApplyOutcome {
    pub gtk3_updated: bool,
    pub gtk4_updated: bool,
    pub gsettings_updated: bool,
    pub niri_input_kdl_updated: bool,
    pub warnings: Vec<String>,
}

/// Validate a font family name before persisting to GTK `settings.ini`, `gsettings`, or JSON.
pub fn validate_font_family_name(raw: &str) -> Result<String, SystemOpsError> {
    let clean = raw.trim();
    if clean.is_empty() || clean.len() > 128 {
        return Err(SystemOpsError::Validation(
            "font family name must be 1..=128 characters".into(),
        ));
    }
    if clean.starts_with('-')
        || clean.chars().any(|c| {
            c.is_control()
                || is_bidi_or_format_char(c)
                || matches!(c, '[' | ']' | '=' | '"' | ';' | '\\' | '{' | '}')
        })
    {
        return Err(SystemOpsError::Validation(
            "font family name contains disallowed control, Bidi, or delimiter characters".into(),
        ));
    }
    Ok(clean.to_string())
}

/// Validate a desktop icon or cursor theme directory identifier.
pub fn validate_theme_id(raw: &str) -> Result<String, SystemOpsError> {
    let clean = raw.trim();
    if clean.is_empty() || clean.len() > 128 {
        return Err(SystemOpsError::Validation(
            "theme name must be 1..=128 characters".into(),
        ));
    }
    if clean.contains("..")
        || clean.starts_with('.')
        || clean.starts_with('-')
        || clean.chars().any(|c| {
            c.is_control()
                || is_bidi_or_format_char(c)
                || matches!(c, '/' | '\\' | '"' | '{' | '}' | ';' | '=' | '[' | ']')
        })
    {
        return Err(SystemOpsError::Validation(
            "theme name contains invalid path, Bidi, or delimiter characters".into(),
        ));
    }
    Ok(clean.to_string())
}

/// Validate UI / monospace font size in points (`6..=48`).
pub fn validate_font_size_pt(size_pt: u32) -> Result<u32, SystemOpsError> {
    if !(6..=48).contains(&size_pt) {
        return Err(SystemOpsError::Validation(
            "font size must be in 6..=48 pt".into(),
        ));
    }
    Ok(size_pt)
}

/// Validate XCursor size in pixels (`16..=96`, matching `InputSettingsKdl::validate_ranges`).
pub fn validate_cursor_size(size: u32) -> Result<u32, SystemOpsError> {
    if !(16..=96).contains(&size) {
        return Err(SystemOpsError::Validation(
            "cursor size must be in 16..=96 px".into(),
        ));
    }
    Ok(size)
}

fn resolve_xdg_config_home() -> Option<PathBuf> {
    crate::fs_safe::resolve_xdg_dir_strict("XDG_CONFIG_HOME", ".config")
        .ok()
        .filter(|p| is_clean_abs_dir(p))
}

fn resolve_xdg_data_home() -> Option<PathBuf> {
    crate::fs_safe::resolve_xdg_dir_strict("XDG_DATA_HOME", ".local/share")
        .ok()
        .filter(|p| is_clean_abs_dir(p))
}

/// Return `(gtk3_settings_ini, gtk4_settings_ini)` resolved strictly from XDG env vars.
pub fn default_gtk_settings_paths() -> Option<(PathBuf, PathBuf)> {
    let cfg = resolve_xdg_config_home()?;
    Some((
        cfg.join("gtk-3.0/settings.ini"),
        cfg.join("gtk-4.0/settings.ini"),
    ))
}

/// Return deduplicated XDG icon/cursor search directories in priority order
/// (`$XDG_DATA_HOME/icons`, `$HOME/.icons`, `$XDG_DATA_DIRS/icons`, `/usr/share/icons`).
pub fn default_icon_search_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut push_unique = |p: PathBuf| {
        if !dirs.iter().any(|existing| existing == &p) {
            dirs.push(p);
        }
    };

    if let Some(data_home) = resolve_xdg_data_home() {
        push_unique(data_home.join("icons"));
    }
    if let Ok(home) = crate::fs_safe::resolve_home_dir_trusted()
        && is_clean_abs_dir(&home)
    {
        push_unique(home.join(".icons"));
    }

    let xdg_data_dirs = env::var_os("XDG_DATA_DIRS")
        .filter(|v| !v.is_empty())
        .map(|v| env::split_paths(&v).collect::<Vec<_>>())
        .unwrap_or_else(|| {
            vec![
                PathBuf::from("/usr/local/share"),
                PathBuf::from("/usr/share"),
            ]
        });
    for base in xdg_data_dirs {
        if is_clean_abs_dir(&base) {
            push_unique(base.join("icons"));
        }
    }
    push_unique(PathBuf::from("/usr/share/icons"));
    dirs
}
