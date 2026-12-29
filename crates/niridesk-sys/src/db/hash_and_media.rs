//! File digests, image metadata and URL checks shared by storage repositories.
//! No database, filesystem or network I/O. Delegate the standard digest to
//! the existing ring dependency so large images and rule snapshots share
//! its platform dispatch and the same byte format as previous releases.

use ring::digest::{Context, SHA256};
use super::{MAX_TEXT_PREVIEW_CHARS, is_bidi_or_invisible};

pub struct Sha256Hasher(Context);

impl Default for Sha256Hasher {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha256Hasher {
    pub fn new() -> Self {
        Self(Context::new(&SHA256))
    }

    pub fn update(&mut self, data: &[u8]) {
        self.0.update(data);
    }

    pub fn finalize_bytes(self) -> [u8; 32] {
        let mut bytes = [0; 32];
        bytes.copy_from_slice(self.0.finish().as_ref());
        bytes
    }

    pub fn finalize_hex(self) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let digest = self.finalize_bytes();
        let mut out = String::with_capacity(64);
        for byte in digest {
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0f) as usize] as char);
        }
        out
    }
}

/// SHA-256 digest returning 32 raw bytes.
pub fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256Hasher::new();
    hasher.update(data);
    hasher.finalize_bytes()
}

/// Lowercase 64-char hex SHA-256 digest.
pub fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256Hasher::new();
    hasher.update(data);
    hasher.finalize_hex()
}

/// Sniff `(width, height)` pixel dimensions from PNG, WebP, or JPEG headers without pixel decode.
/// Safely returns `None` on truncated, corrupt, or non-image payloads.
pub fn sniff_image_dimensions(mime_type: &str, bytes: &[u8]) -> Option<(u32, u32)> {
    // 1. PNG (`\x89PNG\r\n\x1a\n` + 4-byte len + `IHDR` + u32 width + u32 height = 24 bytes)
    if bytes.len() >= 24
        && &bytes[0..8] == b"\x89PNG\r\n\x1a\n"
        && &bytes[12..16] == b"IHDR"
    {
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        if w > 0 && h > 0 {
            return Some((w, h));
        }
    }

    // 2. WebP (`RIFF....WEBP`)
    if bytes.len() >= 30 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        match &bytes[12..16] {
            b"VP8 " if bytes.len() >= 30 && bytes[23..26] == [0x9d, 0x01, 0x2a] => {
                let w = u32::from(u16::from_le_bytes([bytes[26], bytes[27]]) & 0x3fff);
                let h = u32::from(u16::from_le_bytes([bytes[28], bytes[29]]) & 0x3fff);
                if w > 0 && h > 0 {
                    return Some((w, h));
                }
            }
            b"VP8L" if bytes.len() >= 25 && bytes[20] == 0x2f => {
                let bits = u32::from_le_bytes([bytes[21], bytes[22], bytes[23], bytes[24]]);
                let w = (bits & 0x3fff) + 1;
                let h = ((bits >> 14) & 0x3fff) + 1;
                return Some((w, h));
            }
            b"VP8X" if bytes.len() >= 30 => {
                let w = (u32::from(bytes[24])
                    | (u32::from(bytes[25]) << 8)
                    | (u32::from(bytes[26]) << 16))
                    + 1;
                let h = (u32::from(bytes[27])
                    | (u32::from(bytes[28]) << 8)
                    | (u32::from(bytes[29]) << 16))
                    + 1;
                return Some((w, h));
            }
            _ => {}
        }
    }

    // 3. JPEG (`\xff\xd8` SOI marker scan for SOF markers)
    if (mime_type.contains("jpeg") || mime_type.contains("jpg") || bytes.starts_with(&[0xff, 0xd8]))
        && bytes.len() >= 11
        && bytes[0] == 0xff
        && bytes[1] == 0xd8
    {
        let mut pos = 2_usize;
        while pos + 8 < bytes.len() {
            if bytes[pos] != 0xff {
                pos += 1;
                continue;
            }
            while pos < bytes.len() && bytes[pos] == 0xff {
                pos += 1;
            }
            if pos >= bytes.len() {
                break;
            }
            let marker = bytes[pos];
            pos += 1;
            if marker == 0xd8 || marker == 0xd9 || (0xd0..=0xd7).contains(&marker) || marker == 0x01
            {
                continue;
            }
            if pos + 2 > bytes.len() {
                break;
            }
            let seg_len = usize::from(u16::from_be_bytes([bytes[pos], bytes[pos + 1]]));
            if seg_len < 2 || pos + seg_len > bytes.len() {
                break;
            }
            if matches!(
                marker,
                0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf
            ) && seg_len >= 7
            {
                let h = u32::from(u16::from_be_bytes([bytes[pos + 3], bytes[pos + 4]]));
                let w = u32::from(u16::from_be_bytes([bytes[pos + 5], bytes[pos + 6]]));
                if w > 0 && h > 0 {
                    return Some((w, h));
                }
            }
            pos += seg_len;
        }
    }

    None
}

pub(super) fn extract_text_preview(mime_type: &str, payload: &[u8]) -> Option<String> {
    if mime_type.starts_with("image/") {
        return None;
    }
    let text = std::str::from_utf8(payload).ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Some(String::new());
    }
    let bytes = trimmed.as_bytes();
    let stripped_lead = trimmed.trim_start_matches(is_bidi_or_invisible);
    let sb = stripped_lead.as_bytes();
    let looks_like_http = (sb.len() >= 7 && sb[..7].eq_ignore_ascii_case(b"http://"))
        || (sb.len() >= 8 && sb[..8].eq_ignore_ascii_case(b"https://"));
    // Keep raw `payload` untouched; strip canonical 17-char Bidi/invisible chars from display
    // previews, and mark URL-like entries with U+FFFD if poisoned so `is_link()` rejects them.
    let mut preview = String::with_capacity(bytes.len().min(MAX_TEXT_PREVIEW_CHARS * 4));
    for ch in trimmed.chars().take(MAX_TEXT_PREVIEW_CHARS) {
        if is_bidi_or_invisible(ch) {
            if looks_like_http {
                preview.push('\u{FFFD}');
            }
        } else if ch.is_control() && looks_like_http {
            preview.push('\u{FFFD}');
        } else {
            preview.push(ch);
        }
    }
    Some(preview)
}

/// Strict pure-Rust validator accepting ONLY single-line `http://` or `https://` URLs.
///
/// Rejects dangerous schemes (`file://`, `javascript:`, `data:`, `vbscript:`, `ftp://`,
/// `mailto:`, etc.), embedded whitespace, control, canonical 17-char Bidi/invisible or
/// replacement (`U+FFFD`) characters, backslashes right after the scheme, and empty hosts.
pub fn extract_safe_http_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 2048 {
        return None;
    }
    if trimmed
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || is_bidi_or_invisible(c) || c == '\u{FFFD}')
    {
        return None;
    }

    let bytes = trimmed.as_bytes();
    let rest = if bytes.len() >= 7 && bytes[..7].eq_ignore_ascii_case(b"http://") {
        &trimmed[7..]
    } else if bytes.len() >= 8 && bytes[..8].eq_ignore_ascii_case(b"https://") {
        &trimmed[8..]
    } else {
        return None;
    };

    if rest.is_empty() || rest.starts_with('/') || rest.starts_with('\\') {
        return None;
    }

    let authority_end = rest
        .find(['/', '?', '#'])
        .unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() || authority.contains('\\') {
        return None;
    }

    // Strip optional `user:pass@` prefix only to verify a non-empty host remains.
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let host = if host_port.starts_with('[') {
        // Bracketed IPv6 literal (`[::1]` or `[::1]:8080`)
        let close = host_port.find(']')?;
        &host_port[..=close]
    } else {
        host_port.split(':').next().unwrap_or("")
    };
    if host.is_empty() || !host.bytes().any(|b| b.is_ascii_alphanumeric()) {
        return None;
    }

    Some(trimmed.to_string())
}

/// Return `true` when `raw` is strictly a safe single-line `http://` or `https://` URL.
pub fn is_safe_http_url(raw: &str) -> bool {
    extract_safe_http_url(raw).is_some()
}
