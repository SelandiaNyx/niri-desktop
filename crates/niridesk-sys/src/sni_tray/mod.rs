//! Native Freedesktop & KDE StatusNotifier (`StatusNotifierWatcher`, `StatusNotifierHost`,
//! `StatusNotifierItem`) and Canonical `com.canonical.dbusmenu` engine built on `zbus 6.6`.
//!
//! Does NOT render GTK tray button widgets (owned by `niridesk-shell`) or upload stage icons directly.
//! Safety invariant: bounded D-Bus and `/proc` byte reads; vanished PIDs degrade cleanly to `None`.

use std::future::Future;
use std::path::{Component, Path};
use std::pin::Pin;
use std::time::Duration;

use thiserror::Error;
use zbus::export::futures_core::Stream;

mod dbusmenu;
mod icon_decode;
mod item_proxy;
mod proc_identity;
mod watcher;

#[cfg(test)]
mod tests;

pub use dbusmenu::{
    DbusMenuClient, TrayMenuNode, TrayMenuToggleType, parse_dbusmenu_layout_owned,
    parse_dbusmenu_layout_variant, parse_dbusmenu_structure, strip_dbusmenu_mnemonic,
};
pub use icon_decode::{
    SniIconPixmap, SniServiceAddress, argb32_be_to_cairo_bgra8_premultiplied,
    argb32_be_to_rgba8_straight, parse_sni_service_registration, select_best_sni_pixmap,
    split_registered_sni_id,
};
pub use item_proxy::{
    SniItemCategory, SniItemClient, SniItemSnapshot, SniItemStatus, SniScrollOrientation,
    SniToolTip,
};
pub use proc_identity::resolve_process_name_from_proc_in;
pub use watcher::{SniWatcherEvent, StatusNotifierWatcherHandle};

pub const SNI_WATCHER_OBJECT_PATH: &str = "/StatusNotifierWatcher";
pub const SNI_WATCHER_KDE_BUS_NAME: &str = "org.kde.StatusNotifierWatcher";
pub const SNI_WATCHER_FDO_BUS_NAME: &str = "org.freedesktop.StatusNotifierWatcher";

pub const SNI_ITEM_KDE_INTERFACE: &str = "org.kde.StatusNotifierItem";
pub const SNI_ITEM_FDO_INTERFACE: &str = "org.freedesktop.StatusNotifierItem";
pub const SNI_DEFAULT_ITEM_OBJECT_PATH: &str = "/StatusNotifierItem";
pub const DBUSMENU_INTERFACE: &str = "com.canonical.dbusmenu";

pub(super) const MAX_MENU_RECURSION_DEPTH: usize = 16;
pub(super) const MAX_MENU_TOTAL_NODES: usize = 512;
pub(super) const MAX_MENU_PROPS_ENTRIES: usize = 64;
pub(super) const MAX_MENU_LABEL_CHARS: usize = 256;
pub(super) const MAX_MENU_DISPOSITION_CHARS: usize = 64;
pub(super) const MAX_PIXMAP_DIMENSION: i32 = 512;
pub(super) const MAX_PIXMAP_BYTES: usize =
    (MAX_PIXMAP_DIMENSION as usize) * (MAX_PIXMAP_DIMENSION as usize) * 4;
pub(super) const MAX_PIXMAP_CANDIDATES: usize = 16;
pub(super) const MAX_TRAY_ID_CHARS: usize = 256;
pub(super) const MAX_TRAY_TITLE_CHARS: usize = 256;
pub(super) const MAX_TRAY_LABEL_CHARS: usize = 128;
pub(super) const MAX_TRAY_TOOLTIP_CHARS: usize = 1024;
pub(super) const MAX_TRAY_CATEGORY_CHARS: usize = 64;
pub(super) const MAX_ICON_NAME_BYTES: usize = 255;
pub(super) const MAX_THEME_PATH_BYTES: usize = 1024;
pub(super) const MAX_SERVICE_ADDRESS_BYTES: usize = 512;
pub(super) const OWNER_PID_QUERY_TIMEOUT: Duration = Duration::from_millis(250);
pub(super) const DBUS_GET_ALL_TIMEOUT: Duration = Duration::from_millis(500);
pub(super) const DBUS_CALL_TIMEOUT: Duration = Duration::from_millis(1200);
pub(super) const MAX_PROC_COMM_BYTES: u64 = 128;
pub(super) const MAX_PROC_CMDLINE_BYTES: u64 = 4096;
pub(super) const MAX_PROCESS_NAME_CHARS: usize = 64;

/// Requested `com.canonical.dbusmenu.GetLayout` property names.
pub const DBUSMENU_LAYOUT_PROPERTIES: &[&str] = &[
    "label",
    "enabled",
    "visible",
    "type",
    "toggle-type",
    "toggle-state",
    "children-display",
    "icon-name",
    "disposition",
];

#[derive(Debug, Error)]
pub enum SniError {
    #[error("SNI D-Bus error: {0}")]
    Zbus(#[from] zbus::Error),

    #[error("SNI standard D-Bus error: {0}")]
    Fdo(#[from] zbus::fdo::Error),

    #[error("invalid SNI item service address: {0}")]
    InvalidServiceAddress(String),

    #[error("malformed DBusMenu layout payload: {0}")]
    MalformedMenuLayout(String),
}

pub(super) async fn next_stream_item<S: Stream + Unpin>(stream: &mut S) -> Option<S::Item> {
    std::future::poll_fn(|cx| Pin::new(&mut *stream).poll_next(cx)).await
}

/// Canonical 17-character Unicode Bidi override/isolate and invisible zero-width format set.
#[inline]
pub(super) const fn is_bidi_or_format_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

#[inline]
pub(super) fn is_disallowed_control_or_bidi(ch: char) -> bool {
    ch == '\0' || ch.is_control() || is_bidi_or_format_char(ch)
}

/// Sanitize untrusted single-line display text (whitespace collapsed **before** `is_control()`).
pub(super) fn sanitize_single_line_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut pending_space = false;
    let mut count = 0_usize;
    for ch in raw.chars() {
        if is_bidi_or_format_char(ch) {
            continue;
        }
        if matches!(ch, '\r' | '\n' | '\t') || ch.is_whitespace() {
            if count > 0 {
                pending_space = true;
            }
            continue;
        }
        if ch.is_control() {
            continue;
        }
        if pending_space {
            if count >= max_chars {
                break;
            }
            out.push(' ');
            count += 1;
            pending_space = false;
        }
        if count >= max_chars {
            break;
        }
        out.push(ch);
        count += 1;
    }
    out
}

/// Sanitize untrusted multi-line tooltip text, preserving `\n` while stripping Bidi/controls.
pub(super) fn sanitize_multiline_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut pending_space = false;
    let mut pending_newline = false;
    let mut count = 0_usize;
    for ch in raw.chars() {
        if is_bidi_or_format_char(ch) {
            continue;
        }
        if ch == '\r' || ch == '\n' {
            if count > 0 {
                pending_newline = true;
                pending_space = false;
            }
            continue;
        }
        if ch == '\t' || ch.is_whitespace() {
            if count > 0 && !pending_newline {
                pending_space = true;
            }
            continue;
        }
        if ch.is_control() {
            continue;
        }
        if pending_newline {
            if count >= max_chars {
                break;
            }
            out.push('\n');
            count += 1;
            pending_newline = false;
            pending_space = false;
        } else if pending_space {
            if count >= max_chars {
                break;
            }
            out.push(' ');
            count += 1;
            pending_space = false;
        }
        if count >= max_chars {
            break;
        }
        out.push(ch);
        count += 1;
    }
    out
}

/// Validate a Freedesktop icon theme name, rejecting path separators, traversal, Bidi, and controls.
pub(super) fn sanitize_icon_theme_name(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.len() > MAX_ICON_NAME_BYTES {
        return None;
    }
    if matches!(raw, "." | "..") || raw.contains('/') || raw.contains('\\') || raw.contains("..") {
        return None;
    }
    if raw.chars().any(is_disallowed_control_or_bidi) {
        return None;
    }
    Some(raw.to_string())
}

/// Validate an SNI `IconName` (either a theme icon name or a safe absolute image file path).
pub(super) fn sanitize_sni_icon_name(raw: &str) -> String {
    if raw.is_empty() || raw.chars().any(is_disallowed_control_or_bidi) {
        return String::new();
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.starts_with('/') {
        if trimmed.len() > MAX_THEME_PATH_BYTES {
            return String::new();
        }
        let path = Path::new(trimmed);
        if path
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
        {
            return String::new();
        }
        let has_image_ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .is_some_and(|ext| {
                matches!(
                    ext.as_str(),
                    "svg" | "png" | "xpm" | "ico" | "webp" | "jpg" | "jpeg"
                )
            });
        if !has_image_ext {
            return String::new();
        }
        match std::fs::symlink_metadata(path) {
            Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => return String::new(),
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => return String::new(),
            _ => {}
        }
        return trimmed.to_string();
    }
    sanitize_icon_theme_name(trimmed).unwrap_or_default()
}

/// Validate an SNI `IconThemePath`: absolute, no traversal/Bidi/control, and non-symlink directory.
pub(super) fn sanitize_sni_icon_theme_path(raw: &str) -> Option<String> {
    if raw.is_empty()
        || raw.len() > MAX_THEME_PATH_BYTES
        || raw.chars().any(is_disallowed_control_or_bidi)
    {
        return None;
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path = Path::new(trimmed);
    if !path.is_absolute()
        || path
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
    {
        return None;
    }
    let meta = std::fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return None;
    }
    Some(trimmed.to_string())
}

pub(super) fn validate_dbus_target(bus_name: &str, object_path: &str) -> bool {
    !bus_name.is_empty()
        && !object_path.is_empty()
        && bus_name.len() <= MAX_SERVICE_ADDRESS_BYTES
        && object_path.len() <= MAX_SERVICE_ADDRESS_BYTES
        && !bus_name.chars().any(is_disallowed_control_or_bidi)
        && !object_path.chars().any(is_disallowed_control_or_bidi)
        && zbus::names::BusName::try_from(bus_name).is_ok()
        && zbus::ObjectPath::try_from(object_path).is_ok()
}

pub(super) async fn call_dbus_with_timeout<T, F>(
    fut: F,
    timeout: Duration,
    context: &str,
) -> Result<T, SniError>
where
    F: Future<Output = Result<T, zbus::Error>>,
{
    match tokio::time::timeout(timeout, fut).await {
        Ok(Ok(val)) => Ok(val),
        Ok(Err(err)) => Err(SniError::Zbus(err)),
        Err(_) => Err(SniError::Fdo(zbus::fdo::Error::Timeout(format!(
            "{context} timed out after {}ms",
            timeout.as_millis()
        )))),
    }
}

pub(super) fn is_dbus_timeout_error(err: &SniError) -> bool {
    matches!(err, SniError::Fdo(zbus::fdo::Error::Timeout(_)))
}

pub(super) fn is_dbus_unknown_method(err: &SniError) -> bool {
    match err {
        SniError::Zbus(zbus::Error::FDO(fdo)) => {
            matches!(fdo.as_ref(), zbus::fdo::Error::UnknownMethod(_))
        }
        SniError::Zbus(zbus::Error::MethodError(name, _, _)) => {
            name.as_str().contains("UnknownMethod")
        }
        _ => false,
    }
}

pub(super) fn is_dbus_unknown_method_or_iface(err: &SniError) -> bool {
    match err {
        SniError::Zbus(zbus::Error::FDO(fdo)) => matches!(
            fdo.as_ref(),
            zbus::fdo::Error::UnknownInterface(_) | zbus::fdo::Error::UnknownMethod(_)
        ),
        SniError::Zbus(zbus::Error::MethodError(name, _, _)) => {
            let s = name.as_str();
            s.contains("UnknownInterface") || s.contains("UnknownMethod")
        }
        _ => false,
    }
}
