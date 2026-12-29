//! Pure renderers for a single reviewed theme resource. Never discover
//! applications, write files, send process signals or set desktop keys.
//! Selection, path validation, atomic publication and undo live in
//! niridesk-sys. The caller supplies both resolved theme polarities.

pub mod im_media_monitors;
pub mod niri_gtk_qt;
pub mod publication;
pub mod terminals_editors;
mod text;

pub use im_media_monitors::{
    Fcitx5ThemeBundle, render_btop_theme, render_cava_theme, render_fcitx5_theme, render_mpv_conf,
    render_mpv_osc_conf,
};
pub use niri_gtk_qt::{
    GnomePortalSettings, map_accent_to_gnome_portal_name, render_kdeglobals, render_niri_kdl,
    render_niri_kdl_with_rail_style, render_qt6ct_color_scheme, render_qt6ct_conf,
    resolve_gnome_portal_settings, sync_gtk_settings_ini, sync_kdeglobals, sync_qt6ct_conf,
};
pub use terminals_editors::{
    render_alacritty_toml, render_fish_theme, render_nvim_palette_lua, render_yazi_theme_toml,
};
pub use text::DesignWriteError;

#[cfg(test)]
mod tests;
