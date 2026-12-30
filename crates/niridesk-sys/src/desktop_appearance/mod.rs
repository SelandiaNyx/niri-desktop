//! Desktop asset catalog and value validation. Discovery has no authority
//! to choose values, read the settings backend or modify any file. Individual
//! file transactions live in theme_publication. Studio owns the GIO worker.

mod apply;
mod discovery;
mod gtk_and_kdl;
mod types_and_validation;

#[cfg(test)]
mod tests;

use std::time::Duration;

pub(super) const FC_LIST_TIMEOUT: Duration = Duration::from_secs(4);
pub(super) const MAX_ICON_SCAN_ENTRIES_PER_DIR: usize = 512;

pub use apply::probe_desktop_appearance_snapshot;
pub use discovery::{
    discover_icon_and_cursor_themes, parse_fc_list_fonts, probe_font_catalog,
    scan_icon_and_cursor_themes_in, visible_icon_themes,
};
pub use gtk_and_kdl::{format_gtk_font_name, split_gtk_font_name};
pub use types_and_validation::{
    CursorThemeInfo, DesktopAppearanceSnapshot, FontCatalogSnapshot, IconThemeInfo,
    default_icon_search_dirs, validate_cursor_size, validate_font_family_name,
    validate_font_size_pt, validate_theme_id,
};
