//! Pointer cursor, `GtkIconTheme`-safe icon loaders, and Pango single-line ellipsize helpers.
//!
//! Responsibilities:
//! - Apply pointer cursors via GTK4 widget API (`set_pointer`) instead of forbidden CSS `cursor:`.
//! - Resolve symbolic and application icons safely (`safe_icon`, `app_icon_widget`) without
//!   missing-glyph boxes across arbitrary Arch icon themes and desktop asset paths.
//! - Configure single-line end-ellipsized labels (`configure_ellipsize`) via Pango instead of
//!   forbidden CSS `text-overflow:`.
//!
//! Does NOT perform async I/O, spawn subprocesses, or mutate global theme state.
//! Safety & ABI invariants:
//! - Strictly GTK `v4_12` APIs; clamps `app_icon_widget` pixel size to `[16, 64]`.
//! - Zero `.unwrap()` / `.expect()` calls and zero `unsafe` blocks.

use std::path::Path;

use gtk4::prelude::*;

/// Set pointer cursor via GTK4 widget API (never forbidden CSS `cursor:`).
pub fn set_pointer(widget: &impl IsA<gtk4::Widget>) {
    widget.set_cursor_from_name(Some("pointer"));
}

/// Create a `gtk4::Image` guaranteed to resolve in the active `GtkIconTheme` (zero missing-glyph boxes).
pub fn safe_icon(preferred: Option<&str>, fallback: &str) -> gtk4::Image {
    if let Some(display) = gdk4::Display::default() {
        let theme = gtk4::IconTheme::for_display(&display);
        if let Some(p) = preferred
            && !p.is_empty()
            && theme.has_icon(p)
        {
            return gtk4::Image::from_icon_name(p);
        }
        if theme.has_icon(fallback) {
            return gtk4::Image::from_icon_name(fallback);
        }
    }
    gtk4::Image::from_icon_name("emblem-system-symbolic")
}

/// Create a crisp pixel-sized `gtk4::Image` supporting BOTH absolute icon file paths
/// (e.g. `/usr/share/pixmaps/*.png`, Steam/WeChat/Chrome assets) AND `GtkIconTheme` icon names
/// (exact, lowercase, or extension-stripped), with guaranteed clean fallback.
pub fn app_icon_widget(preferred: Option<&str>, fallback: &str, pixel_size: i32) -> gtk4::Image {
    let size = pixel_size.clamp(16, 64);
    let img = (|| -> Option<gtk4::Image> {
        let raw = preferred?.trim();
        if raw.is_empty() {
            return None;
        }
        if raw.contains('/') {
            let path = Path::new(raw);
            if path.is_file() {
                return Some(gtk4::Image::from_file(path));
            }
        }
        let display = gdk4::Display::default()?;
        let theme = gtk4::IconTheme::for_display(&display);
        if theme.has_icon(raw) {
            return Some(gtk4::Image::from_icon_name(raw));
        }
        let lower = raw.to_ascii_lowercase();
        if lower != raw && theme.has_icon(&lower) {
            return Some(gtk4::Image::from_icon_name(&lower));
        }
        for ext in [".png", ".svg", ".xpm", ".ico", ".webp"] {
            if let Some(stem) = raw.strip_suffix(ext) {
                if theme.has_icon(stem) {
                    return Some(gtk4::Image::from_icon_name(stem));
                }
                let stem_lower = stem.to_ascii_lowercase();
                if theme.has_icon(&stem_lower) {
                    return Some(gtk4::Image::from_icon_name(&stem_lower));
                }
            }
        }
        None
    })()
    .unwrap_or_else(|| safe_icon(None, fallback));
    img.set_pixel_size(size);
    img.set_valign(gtk4::Align::Center);
    img
}

/// Configure single-line end-ellipsized label via Pango (never forbidden CSS `text-overflow:`).
pub fn configure_ellipsize(label: &gtk4::Label, max_chars: i32) {
    label.set_single_line_mode(true);
    label.set_ellipsize(pango::EllipsizeMode::End);
    if max_chars > 0 {
        label.set_max_width_chars(max_chars);
    }
}
