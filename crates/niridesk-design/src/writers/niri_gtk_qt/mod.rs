//! Niri layout, KDE/Qt and GTK settings renderers, including color
//! suggestions for portals. All values are returned to the caller. Only
//! the reviewed system backend decides whether to publish a resource.

mod gtk_portal;
mod kde_qt;
mod niri_kdl;
#[cfg(test)]
mod tests;

pub use gtk_portal::{
    GnomePortalSettings, map_accent_to_gnome_portal_name, resolve_gnome_portal_settings,
    sync_gtk_settings_ini,
};
pub use kde_qt::{
    render_kdeglobals, render_qt6ct_color_scheme, render_qt6ct_conf, sync_kdeglobals,
    sync_qt6ct_conf,
};
pub use niri_kdl::{render_niri_kdl, render_niri_kdl_with_rail_style};
