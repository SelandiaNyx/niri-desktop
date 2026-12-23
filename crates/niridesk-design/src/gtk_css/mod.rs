//! Pre-flattened GTK 4.12 solid/`@define-color` stylesheet generator for NiriDesk shell,
//! Studio, and cross-application GTK3/GTK4/Libadwaita themes.
//!
//! Coordinates `base_tokens`, `rail_css`, `drawers_css`, `rail_pods_css`, and `studio_app_css`.
//! Guarantees 0 `var(--*)`, 0 `color-mix()`, 0 `:root`, 0 `@media`, and 0 `GtkCssProvider` warnings.

use crate::contrast::Rgb;
use crate::tokens::ResolvedTheme;

mod base_tokens;
mod drawers_css;
mod rail_css;
mod rail_pods_css;
mod studio_app_css;

pub use base_tokens::{generate_shell_gtk4_css, niridesk_css_tokens};
pub use studio_app_css::{
    generate_adaptive_gtk4_user_css, generate_app_gtk_css, generate_clean_gtk3_user_css,
    generate_named_gtk3_theme_css, generate_named_gtk4_theme_css,
};

/// Target GTK toolkit major version for cross-application `gtk.css` generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GtkVersion {
    Gtk3,
    Gtk4,
}

/// Compute polarity-aware `(error_hover, accent_active)` fills guaranteed to preserve foreground
/// readability across both Dark and Light presets.
pub(crate) fn compute_interactive_polarity_colors(theme: &ResolvedTheme) -> (Rgb, Rgb) {
    let r = &theme.roles;
    let error_hover_pole = if r.on_error.relative_luminance() > r.error.relative_luminance() {
        Rgb::BLACK
    } else {
        Rgb::WHITE
    };
    let error_hover = r.error.mix(error_hover_pole, 0.16).enforce_contrast(
        error_hover_pole,
        r.on_error,
        crate::contrast::WCAG_AA_NORMAL.min(r.error.contrast_ratio(r.on_error)),
    );
    let accent_active_pole = if r.on_accent.relative_luminance() > r.accent.relative_luminance() {
        Rgb::BLACK
    } else {
        Rgb::WHITE
    };
    let accent_active = r.accent.mix(accent_active_pole, 0.18).enforce_contrast(
        accent_active_pole,
        r.on_accent,
        crate::contrast::WCAG_AAA_NORMAL.min(r.accent.contrast_ratio(r.on_accent)),
    );
    (error_hover, accent_active)
}
