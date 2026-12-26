//! Bidi/control text sanitization and bounded zero-TOCTOU icon loading for notification cards.
//!
//! Reuses `crate::surfaces::rail::{is_safe_absolute_icon_file, is_safe_icon_lookup_name}` as the
//! single source of truth for untrusted D-Bus icon paths and theme names.

use crate::surfaces::rail::{is_safe_absolute_icon_file, is_safe_icon_lookup_name};

pub(super) const MAX_NOTIF_ICON_BYTES: usize = 2 * 1024 * 1024;

/// Return `true` for the canonical 17 invisible Unicode Bidi/BOM/ZWSP formatters (`U+061C`,
/// `U+200B..=U+200F`, `U+202A..=U+202E`, `U+2060`, `U+2066..=U+2069`, `U+FEFF`). Strips `U+200D`
/// (ZWJ) for full workspace-canonical parity with upstream `notifications_dbus::sanitize`; no
/// notification card test asserts emoji ZWJ preservation.
const fn is_bidi_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Strip control and Unicode Bidi formatting chars, collapse whitespace runs, trim, and cap length.
pub(super) fn sanitize_notification_text(raw: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut prev_ws = true;
    let mut count = 0_usize;
    for ch in raw.chars() {
        if ch.is_control() || is_bidi_format_char(ch) {
            continue;
        }
        if ch.is_whitespace() {
            if !prev_ws && count < max_chars {
                out.push(' ');
                count += 1;
                prev_ws = true;
            }
            continue;
        }
        if count >= max_chars {
            break;
        }
        out.push(ch);
        count += 1;
        prev_ws = false;
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

pub(super) fn resolve_group_app_icon(app_icon: &str, app_name: &str) -> gtk4::Image {
    let icon = gtk4::Image::new();
    icon.set_pixel_size(18);
    let trimmed = app_icon.trim();
    if trimmed.starts_with('/')
        && let Some(safe_path) = is_safe_absolute_icon_file(trimmed)
        && let Ok(bytes) =
            niridesk_sys::fs_safe::read_bytes_bounded_strict(safe_path, MAX_NOTIF_ICON_BYTES, false)
    {
        let stream = gio::MemoryInputStream::from_bytes(&glib::Bytes::from_owned(bytes));
        if let Ok(pb) =
            gtk4::gdk_pixbuf::Pixbuf::from_stream_at_scale(
                &stream,
                36,
                36,
                true,
                gio::Cancellable::NONE,
            )
        {
            let tex = gdk4::Texture::for_pixbuf(&pb);
            icon.set_paintable(Some(&tex));
            return icon;
        }
    }
    if let Some(display) = gdk4::Display::default() {
        let theme = gtk4::IconTheme::for_display(&display);
        let lower_app = app_name.trim().to_ascii_lowercase();
        for cand in [trimmed, lower_app.as_str()] {
            if is_safe_icon_lookup_name(cand) && theme.has_icon(cand) {
                icon.set_icon_name(Some(cand));
                return icon;
            }
        }
    }
    icon.set_icon_name(Some("preferences-system-notifications-symbolic"));
    icon
}
