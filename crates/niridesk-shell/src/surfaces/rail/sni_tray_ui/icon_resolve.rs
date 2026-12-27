//! Safe SNI tray icon resolution, dynamic `IconThemePath` registration bounds, Fcitx5 text
//! badge support, `breeze-dark` 16px symbolic caps, and validated RGBA8 pixmap fallback.
//!
//! ## Safety Boundary
//! Untrusted D-Bus `StatusNotifierItem` payloads (`icon_name`, `icon_theme_path`) are strictly
//! validated against path traversal (`..`, `/`, `\`, NUL), non-image extensions, and unbounded
//! `gtk4::IconTheme` search-path growth.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

use gtk4::prelude::*;
use niridesk_sys::{SniItemSnapshot, SniItemStatus};

use super::dbusmenu::{is_bidi_format_char, sanitize_tray_text};
use crate::surfaces::resolve_first_available_icon;

/// Upper bound on dynamic per-app `IconThemePath` entries registered on the GTK display theme.
pub(super) const MAX_DYNAMIC_ICON_THEME_PATHS: usize = 32;

/// Validate an SNI `icon_name` before joining it onto a theme directory.
///
/// Rejects empty strings, names > 255 bytes, `.`, `..`, path separators, `..` substrings,
/// NUL bytes, whitespace, ASCII/Unicode control characters, and Bidi/invisible format characters
/// so untrusted D-Bus names can never traverse outside `theme_dir` or spoof lookups.
pub(crate) fn is_safe_icon_lookup_name(icon_name: &str) -> bool {
    if icon_name.is_empty() || icon_name.len() > 255 {
        return false;
    }
    if matches!(icon_name, "." | "..") {
        return false;
    }
    if icon_name.contains('/') || icon_name.contains('\\') || icon_name.contains("..") {
        return false;
    }
    !icon_name
        .chars()
        .any(|c| c == '\0' || c.is_whitespace() || c.is_control() || is_bidi_format_char(c))
}

/// Return `true` if `path` has a recognized image file extension (ASCII case-insensitive).
fn has_recognized_icon_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .is_some_and(|ext| {
            matches!(
                ext.as_str(),
                "svg" | "png" | "xpm" | "ico" | "webp" | "jpg" | "jpeg"
            )
        })
}

/// Validate a direct absolute icon file path exposed by an SNI item.
///
/// Requires an absolute path without `..` components, a recognized image extension
/// (ASCII case-insensitive), and an existing regular file. Symlinks are resolved via
/// `std::fs::canonicalize` so legitimate icon-theme symlinks (e.g. `foo.png -> bar.svg`) still
/// pass while symlinks to non-image files (e.g. `evil.png -> /etc/passwd`), dangling links, or
/// directories are rejected.
pub(crate) fn is_safe_absolute_icon_file(raw: &str) -> Option<&Path> {
    if raw.is_empty() || raw.contains('\0') {
        return None;
    }
    let path = Path::new(raw);
    if !path.is_absolute() {
        return None;
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return None;
    }
    if !has_recognized_icon_extension(path) {
        return None;
    }
    let meta = std::fs::symlink_metadata(path).ok()?;
    let ft = meta.file_type();
    if ft.is_file() {
        return Some(path);
    }
    if ft.is_symlink() {
        // Resolve the full symlink chain and verify the final target is also a regular image file
        // with no embedded NUL byte so `evil.png -> /etc/passwd` cannot bypass extension checks.
        let target = std::fs::canonicalize(path).ok()?;
        if target.as_os_str().as_encoded_bytes().contains(&0)
            || !has_recognized_icon_extension(&target)
        {
            return None;
        }
        let target_meta = std::fs::symlink_metadata(&target).ok()?;
        return target_meta.file_type().is_file().then_some(path);
    }
    None
}

/// Return `true` if `tp` should be appended to `gtk4::IconTheme` search paths.
///
/// Enforces absolute directory path without `ParentDir` components and caps total registered
/// dynamic theme directories at [`MAX_DYNAMIC_ICON_THEME_PATHS`].
pub(crate) fn should_register_icon_theme_path(
    added_paths: &mut HashSet<PathBuf>,
    tp: &Path,
) -> bool {
    if added_paths.len() >= MAX_DYNAMIC_ICON_THEME_PATHS {
        return false;
    }
    if !tp.is_absolute() || tp.components().any(|c| matches!(c, Component::ParentDir)) {
        return false;
    }
    if !tp.is_dir() {
        return false;
    }
    added_paths.insert(tp.to_path_buf())
}

pub(super) fn find_icon_in_theme_path(theme_dir: &Path, icon_name: &str) -> Option<PathBuf> {
    // Reject traversal or malformed names before cache lookup or filesystem access.
    if !is_safe_icon_lookup_name(icon_name) {
        return None;
    }
    // Memoize theme-path lookups (including negative hits) so rebuilds never re-walk directories
    // synchronously on the GTK main thread.
    thread_local! {
        static ICON_PATH_CACHE: RefCell<HashMap<(PathBuf, String), Option<PathBuf>>> =
            RefCell::new(HashMap::new());
    }
    let cache_key = (theme_dir.to_path_buf(), icon_name.to_string());
    if let Some(hit) = ICON_PATH_CACHE.with(|c| c.borrow().get(&cache_key).cloned()) {
        return hit;
    }
    if !theme_dir.is_dir() {
        ICON_PATH_CACHE.with(|c| {
            let mut m = c.borrow_mut();
            if m.len() >= 512 {
                m.clear();
            }
            m.insert(cache_key, None);
        });
        return None;
    }
    let mut found = None;
    for ext in ["svg", "png", "xpm"] {
        let direct = theme_dir.join(format!("{icon_name}.{ext}"));
        if direct.is_file() {
            found = Some(direct);
            break;
        }
    }
    if found.is_none()
        && let Ok(entries) = std::fs::read_dir(theme_dir)
    {
        'outer: for entry in entries.flatten().take(12) {
            let sub = entry.path();
            if !sub.is_dir() {
                continue;
            }
            for ext in ["svg", "png"] {
                let candidate = sub.join(format!("{icon_name}.{ext}"));
                if candidate.is_file() {
                    found = Some(candidate);
                    break 'outer;
                }
            }
        }
    }
    ICON_PATH_CACHE.with(|c| {
        let mut m = c.borrow_mut();
        if m.len() >= 512 {
            m.clear();
        }
        m.insert(cache_key, found.clone());
    });
    found
}

pub(super) fn build_sni_tray_widget(
    item: &SniItemSnapshot,
    added_paths: &mut HashSet<PathBuf>,
) -> gtk4::Widget {
    // Support text-label tray items (e.g. Fcitx5 with `PreferTextIcon=True` exposing `"中"` / `"EN"`).
    if let Some(ref raw_label) = item.label {
        let short = sanitize_tray_text(raw_label);
        if !short.is_empty() && short.chars().count() <= 3 && item.icon_name.trim().is_empty() {
            let lbl = gtk4::Label::new(Some(&short));
            lbl.add_css_class("nd-tabular");
            return lbl.upcast();
        }
    }
    let (img, pixel_size) = build_sni_tray_image(item, added_paths);
    img.set_pixel_size(pixel_size);
    img.upcast()
}

fn sni_pixmap_has_visible_pixels(rgba8: &[u8]) -> bool {
    rgba8.as_chunks::<4>().0.iter().any(|px| px[3] > 8)
}

fn build_sni_tray_image(
    item: &SniItemSnapshot,
    added_paths: &mut HashSet<PathBuf>,
) -> (gtk4::Image, i32) {
    let preferred_name = if item.status == SniItemStatus::NeedsAttention {
        item.attention_icon_name
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&item.icon_name)
    } else {
        item.icon_name.as_str()
    }
    .trim();

    let is_fcitx = item.id.to_ascii_lowercase().contains("fcitx")
        || item.title.contains("输入法")
        || preferred_name.to_ascii_lowercase().contains("fcitx");

    if !preferred_name.is_empty() {
        if let Some(as_path) = is_safe_absolute_icon_file(preferred_name) {
            return (gtk4::Image::from_file(as_path), 16);
        }
        if let Some(ref theme_path) = item.icon_theme_path {
            let tp = Path::new(theme_path);
            if let Some(found) = find_icon_in_theme_path(tp, preferred_name) {
                return (gtk4::Image::from_file(found), 16);
            }
            if should_register_icon_theme_path(added_paths, tp)
                && let Some(display) = gdk4::Display::default()
            {
                let icon_theme = gtk4::IconTheme::for_display(&display);
                icon_theme.add_search_path(tp);
            }
        }

        // Build prioritized candidate chain:
        // IMPORTANT: In Arch `breeze-dark`, `devices/32/input-keyboard-symbolic.svg` (selected at
        // 18px @ scale=2 on fractional HiDPI displays like 1.25x) renders as a solid blank white
        // square under GTK 4.24 symbolic recoloring. Prefer crisp `fcitx-kbd` for Fcitx keyboard
        // state, and cap all `*-symbolic` tray icons at 16px (`16@2x/`).
        let mut candidates: Vec<String> = Vec::with_capacity(8);
        if is_fcitx
            && matches!(
                preferred_name,
                "input-keyboard-symbolic" | "input-keyboard" | "fcitx-kbd-symbolic"
            )
        {
            candidates.push("fcitx-kbd".to_string());
        }
        candidates.push(preferred_name.to_string());
        if let Some(stripped_sym) = preferred_name.strip_suffix("-symbolic") {
            candidates.push(stripped_sym.to_string());
        }
        if let Some(stripped_app) = preferred_name.strip_prefix("org.fcitx.Fcitx5.") {
            candidates.push(stripped_app.to_string());
            if let Some(s) = stripped_app.strip_suffix("-symbolic") {
                candidates.push(s.to_string());
            }
        }
        if is_fcitx {
            for fallback in ["fcitx", "org.fcitx.Fcitx5", "input-keyboard-symbolic"] {
                candidates.push(fallback.to_string());
            }
        }

        if let Some(display) = gdk4::Display::default() {
            let icon_theme = gtk4::IconTheme::for_display(&display);
            for cand in &candidates {
                if is_safe_icon_lookup_name(cand) && icon_theme.has_icon(cand) {
                    return (gtk4::Image::from_icon_name(cand), 16);
                }
            }
        }
    }

    if let Some(ref pix) = item.icon_pixmap
        && pix.width > 0
        && pix.height > 0
        && let Some(stride) = (pix.width as usize).checked_mul(4)
        && let Some(required_len) = stride.checked_mul(pix.height as usize)
        && let Some(slice) = pix.rgba8.get(..required_len)
        && sni_pixmap_has_visible_pixels(slice)
    {
        let bytes = glib::Bytes::from(&pix.rgba8);
        let tex = gdk4::MemoryTexture::new(
            pix.width as i32,
            pix.height as i32,
            gdk4::MemoryFormat::R8g8b8a8,
            &bytes,
            stride,
        );
        return (gtk4::Image::from_paintable(Some(&tex)), 16);
    }

    if is_fcitx {
        let fb = resolve_first_available_icon(&[
            "fcitx-kbd",
            "fcitx",
            "org.fcitx.Fcitx5",
            "input-keyboard-symbolic",
        ]);
        return (gtk4::Image::from_icon_name(fb), 16);
    }

    (
        gtk4::Image::from_icon_name("application-x-executable-symbolic"),
        16,
    )
}
