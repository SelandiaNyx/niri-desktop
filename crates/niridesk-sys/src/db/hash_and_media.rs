//! Pure-Rust SHA-256 hasher, image header dimension sniffer, text preview builder,
//! and strict HTTP(S) URL sanitizer shared by clipboard and persistence repositories.
//!
//! Zero SQLite or filesystem side effects; zero external crypto dependencies.

use super::{MAX_TEXT_PREVIEW_CHARS, is_bidi_or_invisible};

/// Streaming FIPS 180-4 SHA-256 hasher so large files can be fingerprinted with a fixed stack buffer.
pub struct Sha256Hasher {
    state: [u32; 8],
    total_len: u64,
    buf: [u8; 64],
    buf_len: usize,
}

impl Default for Sha256Hasher {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha256Hasher {
    pub const fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c,
                0x1f83d9ab, 0x5be0cd19,
            ],
            total_len: 0,
            buf: [0_u8; 64],
            buf_len: 0,
        }
    }

    fn compress(state: &mut [u32; 8], block: &[u8; 64]) {
        const K: [u32; 64] = [
            0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
            0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
            0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
            0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
            0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
            0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
            0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
            0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
            0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
            0xc67178f2,
        ];

        let mut w = [0_u32; 64];
        for (i, word) in w.iter_mut().take(16).enumerate() {
            let off = i * 4;
            *word = u32::from_be_bytes([block[off], block[off + 1], block[off + 2], block[off + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = *state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
        state[5] = state[5].wrapping_add(f);
        state[6] = state[6].wrapping_add(g);
        state[7] = state[7].wrapping_add(hh);
    }

    pub fn update(&mut self, data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        let mut offset = 0;
        if self.buf_len > 0 {
            let need = 64 - self.buf_len;
            if data.len() < need {
                self.buf[self.buf_len..self.buf_len + data.len()].copy_from_slice(data);
                self.buf_len += data.len();
                return;
            }
            self.buf[self.buf_len..64].copy_from_slice(&data[..need]);
            let block = self.buf;
            Self::compress(&mut self.state, &block);
            self.buf_len = 0;
            offset = need;
        }
        while offset + 64 <= data.len() {
            let mut block = [0_u8; 64];
            block.copy_from_slice(&data[offset..offset + 64]);
            Self::compress(&mut self.state, &block);
            offset += 64;
        }
        if offset < data.len() {
            let rem = data.len() - offset;
            self.buf[..rem].copy_from_slice(&data[offset..]);
            self.buf_len = rem;
        }
    }

    pub fn finalize_bytes(mut self) -> [u8; 32] {
        let bit_len = self.total_len.wrapping_mul(8);
        let rem_len = self.buf_len;
        let mut tail = [0_u8; 128];
        tail[..rem_len].copy_from_slice(&self.buf[..rem_len]);
        tail[rem_len] = 0x80;

        if rem_len < 56 {
            tail[56..64].copy_from_slice(&bit_len.to_be_bytes());
            let mut b0 = [0_u8; 64];
            b0.copy_from_slice(&tail[..64]);
            Self::compress(&mut self.state, &b0);
        } else {
            tail[120..128].copy_from_slice(&bit_len.to_be_bytes());
            let mut b0 = [0_u8; 64];
            let mut b1 = [0_u8; 64];
            b0.copy_from_slice(&tail[..64]);
            b1.copy_from_slice(&tail[64..128]);
            Self::compress(&mut self.state, &b0);
            Self::compress(&mut self.state, &b1);
        }

        let mut out = [0_u8; 32];
        for (i, word) in self.state.iter().enumerate() {
            out[i * 4..(i + 1) * 4].copy_from_slice(&word.to_be_bytes());
        }
        out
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

/// Pure-Rust FIPS 180-4 SHA-256 digest returning 32 raw bytes.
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
