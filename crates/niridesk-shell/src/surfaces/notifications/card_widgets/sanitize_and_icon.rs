//! Bidi/control text sanitization and bounded zero-TOCTOU icon loading for notification cards.
//!
//! Reuses `crate::surfaces::rail::{is_safe_absolute_icon_file, is_safe_icon_lookup_name}` as the
//! single source of truth for untrusted D-Bus icon paths and theme names.

use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;

use crate::surfaces::rail::{is_safe_absolute_icon_file, is_safe_icon_lookup_name};

pub(super) const MAX_NOTIF_ICON_BYTES: usize = 2 * 1024 * 1024;

/// Collapse `\r`/`\n`/`\t` and non-control Unicode whitespace to `' '` before stripping remaining
/// C0/DEL/C1 controls and Unicode Bidi chars, trim edges, and cap scalar count without ellipsis.
// Cannot delegate directly to `niridesk_sys::text_sanitize::sanitize_single_line`: that helper
// appends `'…'` on truncation and treats VT/FF/NEL (`\x0B`/`\x0C`/`\u{0085}`) as separators.
pub(super) fn sanitize_notification_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 || raw.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut pending_space = false;
    let mut count = 0_usize;
    for ch in raw.chars() {
        // Collapse CR/LF/TAB and non-control Unicode whitespace before `is_control()` so line
        // breaks and tabs separate tokens instead of fusing words, while VT/FF/NEL stay stripped.
        if matches!(ch, '\r' | '\n' | '\t') || (!ch.is_control() && ch.is_whitespace()) {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if ch.is_control() || is_bidi_or_invisible_format(ch) {
            continue;
        }
        let need = usize::from(pending_space) + 1;
        if count.saturating_add(need) > max_chars {
            break;
        }
        if pending_space {
            out.push(' ');
            count += 1;
            pending_space = false;
        }
        out.push(ch);
        count += 1;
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
