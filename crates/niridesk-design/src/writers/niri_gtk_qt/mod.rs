//! Compositor, desktop toolkit, and XDG portal theme renderers/synchronizers:
//! Niri `theme.kdl`, KDE `kdeglobals`, Qt6ct (`qt6ct.conf` + 22-role `QPalette`),
//! GTK 3/4 `settings.ini`, and live `org.gnome.desktop.interface` portal settings.
//!
//! - `niri_kdl`: `render_niri_kdl` and `render_niri_kdl_with_rail_style`.
//! - `kde_qt`: KDE `kdeglobals`, Qt6ct color scheme & config rendering/merging.
//! - `gtk_portal`: GTK 3/4 `settings.ini` sync and bounded live `gsettings` portal sync.
//! - `tests`: Niri KDL validation, KDE/Qt/GTK merging, and portal accent mapping tests.
//! - **Explicitly does NOT own**: GTK CSS generation (`gtk_css.rs`) or disk/symlink-safe writes (`atomic_io.rs`).

mod gtk_portal;
mod kde_qt;
mod niri_kdl;
#[cfg(test)]
mod tests;

pub(crate) use gtk_portal::is_live_gtk4_settings_target;
pub use gtk_portal::{
    GnomePortalSettings, map_accent_to_gnome_portal_name, resolve_gnome_portal_settings,
    sync_gnome_desktop_portal_settings, sync_gtk_settings_ini,
};
pub use kde_qt::{
    render_kdeglobals, render_qt6ct_color_scheme, render_qt6ct_conf, sync_kdeglobals,
    sync_qt6ct_conf,
};
pub use niri_kdl::{render_niri_kdl, render_niri_kdl_with_rail_style};
