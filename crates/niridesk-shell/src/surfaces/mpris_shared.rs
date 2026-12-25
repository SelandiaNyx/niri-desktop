//! Shared MPRIS media rendering primitives for `Quick Control Deck` and `Dynamic Island`.
//!
//! ## What This Module Owns
//! - Bounded `LRU(4)` CPU `gdk4::MemoryTexture` album art cache (`AlbumArtCache`) cleared on
//!   surface `unrealize` so zero DMA-BUF textures linger while hidden.
//! - Strict local `file://` album art path validator (`validate_local_art_path`) rejecting remote
//!   URLs, `..` traversal, non-image extensions, directories, and oversized (`> 8 MiB`) files.
//! - Bounded synchronous RGBA8 pixbuf decoder (`decode_album_art_rgba`) meant for `gio::spawn_blocking`.
//! - Tabular microsecond time formatters (`format_mpris_time_us`, `format_mpris_elapsed_total`).
//! - Whitespace-first bounded Unicode Bidi/BOM/control sanitizer (`sanitize_mpris_text`) and
//!   localized fallback resolver (`sanitize_mpris_labels`) for untrusted MPRIS display strings.
//!
//! ## What This Module Does NOT Own
//! - MPRIS D-Bus method calls (`niridesk-sys`) or surface layout / input state machines.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};

use gtk4::prelude::WidgetExt;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::MprisTrackInfo;
use niridesk_sys::dbus_services::clamp_mpris_seek_position_us;

pub(crate) const ALBUM_ART_CACHE_CAP: usize = 4;
pub(crate) const ALBUM_ART_SIZE_PX: i32 = 48;
pub(crate) const MAX_MPRIS_TITLE_CHARS: usize = 120;
pub(crate) const MAX_MPRIS_ARTIST_CHARS: usize = 96;
pub(crate) const MAX_MPRIS_ALBUM_CHARS: usize = 96;
pub(crate) const MAX_MPRIS_PLAYER_CHARS: usize = 48;
const MAX_ALBUM_ART_FILE_BYTES: u64 = 8 * 1024 * 1024;

/// Sanitized single-line MPRIS display strings with localized fallback flags.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SanitizedMprisLabels {
    pub(crate) title: String,
    pub(crate) title_is_user_content: bool,
    pub(crate) artist: String,
    pub(crate) artist_is_user_content: bool,
    pub(crate) subtitle: String,
    pub(crate) subtitle_is_user_content: bool,
    pub(crate) player_identity: String,
    pub(crate) player_label: String,
    pub(crate) player_is_user_content: bool,
}

/// Returns `true` for Unicode Bidi override/isolate/mark controls (`U+061C`, `U+200E..=U+200F`,
/// `U+202A..=U+202E`, `U+2066..=U+2069`), zero-width format chars (`U+200B..=U+200D`, `U+2060`),
/// and BOM/ZWNBSP (`U+FEFF`).
#[inline]
const fn is_bidi_or_bom_char(ch: char) -> bool {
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

/// Sanitize an untrusted MPRIS display string for single-line GTK label rendering.
///
/// Uses `O(max_chars)` memory even on oversized adversarial payloads:
/// - Collapses ASCII/Unicode whitespace (`\r`, `\n`, `\t`, `\x0B`, `\x0C`, `\u{0085}`, NBSP,
///   ideographic space) into a single ASCII `' '` **before** `char::is_control()` so embedded
///   newlines/tabs separate tokens instead of gluing them together.
/// - Strips Unicode Bidi override/isolate/mark controls, zero-width format chars
///   (`U+200B..=U+200D`, `U+2060`), BOM (`U+FEFF`), and remaining C0/C1 controls (`\0`, `\x07`,
///   `\x1B`, `\x7F`, etc.).
/// - Trims leading/trailing whitespace and truncates cleanly on Unicode scalar boundaries to at
///   most `max_chars` characters, appending `'…'` (after trimming trailing space) if truncated.
pub(crate) fn sanitize_mpris_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 || raw.is_empty() {
        return String::new();
    }

    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut char_count = 0_usize;
    let mut pending_space = false;
    let mut has_more = false;

    for ch in raw.chars() {
        // Check whitespace BEFORE `is_control()` because `\r`, `\n`, `\t`, `\x0B`, `\x0C`,
        // and `\u{0085}` match both predicates; collapsing first preserves word boundaries.
        if ch.is_whitespace() {
            if char_count > 0 {
                pending_space = true;
            }
            continue;
        }
        if is_bidi_or_bom_char(ch) || ch.is_control() {
            continue;
        }

        if pending_space {
            if char_count >= max_chars {
                has_more = true;
                break;
            }
            out.push(' ');
            char_count += 1;
            pending_space = false;
        }

        if char_count >= max_chars {
            has_more = true;
            break;
        }
        out.push(ch);
        char_count += 1;
    }

    if !has_more {
        return out;
    }
    if max_chars == 1 {
        return "…".to_string();
    }
    // Reserve one scalar slot for `'…'`, and drop any trailing space so we never emit `"foo …"`.
    out.pop();
    while out.ends_with(' ') {
        out.pop();
    }
    out.push('…');
    out
}

/// Sanitize `player_identity`, `title`, `artist`, and `album`, falling back to `player_identity`
/// or pure single-language localized placeholders when fields are blank after stripping.
pub(crate) fn sanitize_mpris_labels(
    track: &MprisTrackInfo,
    locale: UiLocale,
) -> SanitizedMprisLabels {
    let player_identity = sanitize_mpris_text(&track.player_identity, MAX_MPRIS_PLAYER_CHARS);
    let raw_title = sanitize_mpris_text(&track.title, MAX_MPRIS_TITLE_CHARS);
    let raw_artist = sanitize_mpris_text(&track.artist, MAX_MPRIS_ARTIST_CHARS);
    let raw_album = sanitize_mpris_text(&track.album, MAX_MPRIS_ALBUM_CHARS);

    let unknown_player = tr(locale, "未知播放器", "Unknown Player");
    let unknown_track = tr(locale, "未知曲目", "Unknown Track");

    let (player_label, player_is_user_content) = if !player_identity.is_empty() {
        (player_identity.clone(), true)
    } else {
        (unknown_player.to_string(), false)
    };

    let (title, title_is_user_content) = if !raw_title.is_empty() {
        (raw_title, true)
    } else if !player_identity.is_empty() {
        (player_identity.clone(), true)
    } else {
        (unknown_track.to_string(), false)
    };

    let (artist, artist_is_user_content) = if !raw_artist.is_empty() {
        (raw_artist.clone(), true)
    } else if !player_identity.is_empty() {
        (player_identity.clone(), true)
    } else {
        (unknown_player.to_string(), false)
    };

    let (subtitle, subtitle_is_user_content) = match (raw_artist.as_str(), raw_album.as_str()) {
        ("", "") => {
            if !player_identity.is_empty() {
                (player_identity.clone(), true)
            } else {
                (unknown_player.to_string(), false)
            }
        }
        (a, "") => (a.to_string(), true),
        ("", alb) => (alb.to_string(), true),
        (a, alb) => (format!("{a} · {alb}"), true),
    };

    SanitizedMprisLabels {
        title,
        title_is_user_content,
        artist,
        artist_is_user_content,
        subtitle,
        subtitle_is_user_content,
        player_identity,
        player_label,
        player_is_user_content,
    }
}

/// Toggle `.nd-user-content` so localized fallback placeholders remain covered by copy-purity audits.
pub(crate) fn set_user_content_class(label: &gtk4::Label, is_user_content: bool) {
    if is_user_content {
        label.add_css_class("nd-user-content");
    } else {
        label.remove_css_class("nd-user-content");
    }
}

/// Strict bounded `LRU(4)` cache of decoded CPU `gdk4::MemoryTexture` album art thumbnails.
/// Cleared on surface `unrealize` so zero textures linger while the surface is closed.
#[derive(Default)]
pub(crate) struct AlbumArtCache {
    entries: VecDeque<(PathBuf, gdk4::MemoryTexture)>,
}

impl AlbumArtCache {
    pub(crate) fn get(&mut self, path: &Path) -> Option<gdk4::MemoryTexture> {
        let pos = self.entries.iter().position(|(p, _)| p == path)?;
        let entry = self.entries.remove(pos)?;
        let tex = entry.1.clone();
        self.entries.push_back(entry);
        Some(tex)
    }

    pub(crate) fn insert(&mut self, path: PathBuf, tex: gdk4::MemoryTexture) {
        if let Some(pos) = self.entries.iter().position(|(p, _)| p == &path) {
            self.entries.remove(pos);
        }
        while self.entries.len() >= ALBUM_ART_CACHE_CAP {
            self.entries.pop_front();
        }
        self.entries.push_back((path, tex));
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub(crate) fn contains(&self, path: &Path) -> bool {
        self.entries.iter().any(|(p, _)| p == path)
    }
}

/// Format an MPRIS microsecond timestamp as `MM:SS` (`H:MM:SS` when `>= 1h`).
/// Negative values clamp cleanly to `00:00`.
pub(crate) fn format_mpris_time_us(us: i64) -> String {
    let total_secs = (us.max(0) as u64) / 1_000_000;
    let hours = total_secs / 3600;
    let mins = (total_secs % 3600) / 60;
    let secs = total_secs % 60;
    if hours > 0 {
        format!("{hours}:{mins:02}:{secs:02}")
    } else {
        format!("{mins:02}:{secs:02}")
    }
}

/// Format `MM:SS / MM:SS` elapsed vs total duration for MPRIS scrubber readouts.
pub(crate) fn format_mpris_elapsed_total(pos_us: i64, len_us: Option<i64>) -> String {
    let clamped = clamp_mpris_seek_position_us(pos_us, len_us);
    let total = len_us.filter(|&l| l > 0).unwrap_or(0);
    format!(
        "{} / {}",
        format_mpris_time_us(clamped),
        format_mpris_time_us(total)
    )
}

/// Strictly validate a local `file://` MPRIS `mpris:artUrl` against safe path rules.
/// Rejects remote URLs (`http://`, `https://`, `data:`), remote hosts, NUL bytes, non-image
/// extensions, directories, and oversized files (`> 8 MiB`).
pub(crate) fn validate_local_art_path(art_url: &str) -> Option<PathBuf> {
    let rest = art_url.trim().strip_prefix("file://")?;
    let raw_path = if rest.starts_with('/') {
        rest
    } else {
        let after_host = rest.strip_prefix("localhost/")?;
        return validate_decoded_art_path(&format!("/{after_host}"));
    };
    validate_decoded_art_path(raw_path)
}

fn validate_decoded_art_path(raw_path: &str) -> Option<PathBuf> {
    let decoded = percent_decode_utf8(raw_path)?;
    if decoded.contains('\0') || !decoded.starts_with('/') {
        return None;
    }
    let path = PathBuf::from(&decoded);
    if path
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return None;
    }
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    if !matches!(
        ext.as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "avif"
    ) {
        return None;
    }
    let meta = std::fs::metadata(&path).ok()?;
    if !meta.is_file() || meta.len() > MAX_ALBUM_ART_FILE_BYTES {
        return None;
    }
    Some(path)
}

fn percent_decode_utf8(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = (bytes[i + 1] as char).to_digit(16)?;
            let lo = (bytes[i + 2] as char).to_digit(16)?;
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Decode a validated local album art image into straight RGBA8 pixels scaled within `max_px × max_px`.
pub(crate) fn decode_album_art_rgba(path: &Path, max_px: i32) -> Option<(Vec<u8>, i32, i32)> {
    let dim = max_px.clamp(16, 128);
    let (rgba, w, h) = crate::surfaces::decode_file_to_rgba_bounded(
        path,
        dim,
        dim,
        MAX_ALBUM_ART_FILE_BYTES,
    )?;
    let w_i = i32::try_from(w).ok()?;
    let h_i = i32::try_from(h).ok()?;
    if w_i == 0 || h_i == 0 || w_i > dim || h_i > dim {
        return None;
    }
    Some((rgba, w_i, h_i))
}
