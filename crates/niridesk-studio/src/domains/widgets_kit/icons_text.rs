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

use crate::domains::sanitize::is_bidi_or_invisible_format;

pub(super) const FALLBACK_ICON_NAME: &str = "emblem-system-symbolic";
pub(super) const ICON_MIN_PX: i32 = 16;
pub(super) const ICON_MAX_PX: i32 = 64;
pub(super) const ICON_EXTENSIONS: [&str; 5] = [".png", ".svg", ".xpm", ".ico", ".webp"];

pub(super) fn clamp_icon_pixel_size(pixel_size: i32) -> i32 {
    pixel_size.clamp(ICON_MIN_PX, ICON_MAX_PX)
}

pub(super) fn normalize_ellipsize_max_chars(max_chars: i32) -> Option<i32> {
    (max_chars > 0).then_some(max_chars)
}

fn is_icon_trim_char(ch: char) -> bool {
    ch.is_whitespace() || ch.is_control() || is_bidi_or_invisible_format(ch)
}

fn strip_suffix_ascii_case_insensitive<'a>(s: &'a str, suffix: &str) -> Option<&'a str> {
    let split = s.len().checked_sub(suffix.len())?;
    let tail = s.get(split..)?;
    tail.eq_ignore_ascii_case(suffix).then(|| &s[..split])
}

pub(super) fn normalize_preferred_app_icon(preferred: Option<&str>) -> Option<&str> {
    let raw = preferred?.trim_matches(is_icon_trim_char);
    if raw.is_empty() || raw.chars().any(|c| c.is_control() || is_bidi_or_invisible_format(c)) {
        return None;
    }
    Some(raw)
}

pub(super) fn resolve_safe_icon_name<'a>(
    preferred: Option<&'a str>,
    fallback: &'a str,
    mut has_icon: impl FnMut(&str) -> bool,
) -> &'a str {
    if let Some(p) = normalize_preferred_app_icon(preferred)
        && has_icon(p)
    {
        return p;
    }
    if !fallback.is_empty() && has_icon(fallback) {
        return fallback;
    }
    FALLBACK_ICON_NAME
}

pub(super) fn resolve_app_icon_theme_name(
    raw: &str,
    mut has_icon: impl FnMut(&str) -> bool,
) -> Option<String> {
    if has_icon(raw) {
        return Some(raw.to_string());
    }
    let lower = raw.to_ascii_lowercase();
    if lower != raw && has_icon(&lower) {
        return Some(lower);
    }
    for ext in ICON_EXTENSIONS {
        if let Some(stem) = strip_suffix_ascii_case_insensitive(raw, ext) {
            if has_icon(stem) {
                return Some(stem.to_string());
            }
            let stem_lower = stem.to_ascii_lowercase();
            if stem_lower != stem && has_icon(&stem_lower) {
                return Some(stem_lower);
            }
        }
    }
    None
}

/// Set pointer cursor via GTK4 widget API (never forbidden CSS `cursor:`).
pub fn set_pointer(widget: &impl IsA<gtk4::Widget>) {
    widget.set_cursor_from_name(Some("pointer"));
}

/// Create a `gtk4::Image` guaranteed to resolve in the active `GtkIconTheme` (zero missing-glyph boxes).
pub fn safe_icon(preferred: Option<&str>, fallback: &str) -> gtk4::Image {
    // Gate on `is_initialized_main_thread()` because GTK panics if queried from worker or
    // non-main test threads.
    let name = if gtk4::is_initialized_main_thread()
        && let Some(display) = gdk4::Display::default()
    {
        let theme = gtk4::IconTheme::for_display(&display);
        resolve_safe_icon_name(preferred, fallback, |n| theme.has_icon(n))
    } else {
        FALLBACK_ICON_NAME
    };
    gtk4::Image::from_icon_name(name)
}

/// Create a crisp pixel-sized `gtk4::Image` supporting BOTH absolute icon file paths
/// (e.g. `/usr/share/pixmaps/*.png`, Steam/WeChat/Chrome assets) AND `GtkIconTheme` icon names
/// (exact, lowercase, or extension-stripped), with guaranteed clean fallback.
pub fn app_icon_widget(preferred: Option<&str>, fallback: &str, pixel_size: i32) -> gtk4::Image {
    let size = clamp_icon_pixel_size(pixel_size);
    let img = (|| -> Option<gtk4::Image> {
        let raw = normalize_preferred_app_icon(preferred)?;
        if raw.contains('/') {
            let path = Path::new(raw);
            if path.is_file() {
                return Some(gtk4::Image::from_file(path));
            }
        }
        if !gtk4::is_initialized_main_thread() {
            return None;
        }
        let display = gdk4::Display::default()?;
        let theme = gtk4::IconTheme::for_display(&display);
        resolve_app_icon_theme_name(raw, |n| theme.has_icon(n))
            .map(|name| gtk4::Image::from_icon_name(name.as_str()))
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
    if let Some(limit) = normalize_ellipsize_max_chars(max_chars) {
        label.set_max_width_chars(limit);
    }
}
