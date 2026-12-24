//! Desktop font enumeration, XDG icon & cursor theme discovery, lossless GTK3/GTK4
//! `settings.ini` management, `gsettings` portal sync, and validated Niri `conf/input.kdl`
//! cursor governance (`desktop_appearance`).
//!
//! - **Submodule layout**:
//!   - `types_and_validation`: Core data structures, validators, and XDG path resolution.
//!   - `discovery`: Fontconfig (`fc-list`) classification and XDG icon/cursor theme scanning.
//!   - `gtk_and_kdl`: Lossless GTK3/GTK4 `settings.ini` I/O and surgical `conf/input.kdl` cursor patching.
//!   - `apply`: Aggregated appearance snapshot probing and live `gsettings` / GTK / Niri apply helpers.
//! - **Does NOT own**: Cross-ecosystem color palette generation (`niridesk-design::writers`),
//!   keyboard/mouse/touchpad layout rules (`system_ops::kdl_and_prefs`), or GTK UI widgets.

mod apply;
mod discovery;
mod gtk_and_kdl;
mod types_and_validation;

#[cfg(test)]
mod tests;

use std::time::Duration;

pub(super) const FC_LIST_TIMEOUT: Duration = Duration::from_secs(4);
pub(super) const GSETTINGS_TIMEOUT: Duration = Duration::from_secs(2);
pub(super) const MAX_ICON_SCAN_ENTRIES_PER_DIR: usize = 512;

pub use apply::{
    apply_cursor_theme_and_size, apply_icon_theme, apply_mono_font, apply_ui_font,
    probe_desktop_appearance_snapshot,
};
pub use discovery::{
    discover_icon_and_cursor_themes, parse_fc_list_fonts, probe_font_catalog,
    scan_icon_and_cursor_themes_in, visible_icon_themes,
};
pub use gtk_and_kdl::{
    format_gtk_font_name, parse_gtk_settings_ini, patch_gtk_settings_ini, patch_input_kdl_cursor,
    read_gtk_settings_ini_at, split_gtk_font_name, write_gtk_settings_ini_at,
};
pub use types_and_validation::{
    CursorThemeInfo, DesktopAppearanceApplyOutcome, DesktopAppearanceSnapshot,
    FontCatalogSnapshot, GtkAppearanceSettings, IconThemeInfo, default_gtk_settings_paths,
    default_icon_search_dirs, validate_cursor_size, validate_font_family_name,
    validate_font_size_pt, validate_theme_id,
};
