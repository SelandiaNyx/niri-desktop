//! Shared MPRIS media rendering primitives for `Quick Control Deck` and `Dynamic Island`.
//!
//! ## What This Module Owns
//! - Bounded `LRU(4)` CPU `gdk4::MemoryTexture` album art cache (`AlbumArtCache`) cleared on
//!   surface `unrealize` so zero DMA-BUF textures linger while hidden.
//! - Strict local `file://` album art path validator (`validate_local_art_path`) rejecting remote
//!   URLs, `..` traversal, non-image extensions, directories, and oversized (`> 8 MiB`) files.
//! - Bounded synchronous RGBA8 pixbuf decoder (`decode_album_art_rgba`) meant for `gio::spawn_blocking`.
//! - Tabular microsecond time formatters (`format_mpris_time_us`, `format_mpris_elapsed_total`).
//!
//! ## What This Module Does NOT Own
//! - MPRIS D-Bus method calls (`niridesk-sys`) or surface layout / input state machines.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};

use niridesk_sys::dbus_services::clamp_mpris_seek_position_us;

pub(crate) const ALBUM_ART_CACHE_CAP: usize = 4;
pub(crate) const ALBUM_ART_SIZE_PX: i32 = 48;
const MAX_ALBUM_ART_FILE_BYTES: u64 = 8 * 1024 * 1024;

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
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_ALBUM_ART_FILE_BYTES {
        return None;
    }
    let pb = gtk4::gdk_pixbuf::Pixbuf::from_file_at_scale(path, dim, dim, true).ok()?;
    let w = pb.width().clamp(1, dim) as usize;
    let h = pb.height().clamp(1, dim) as usize;
    let channels = pb.n_channels().max(3) as usize;
    let rowstride = pb.rowstride().max(0) as usize;
    // SAFETY: Reading immutable pixel slice owned by `pb` while `pb` remains alive.
    let raw = unsafe { pb.pixels() };
    if raw.len()
        < rowstride
            .saturating_mul(h.saturating_sub(1))
            .saturating_add(w * channels)
    {
        return None;
    }
    let mut rgba = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        let row = &raw[y * rowstride..];
        for x in 0..w {
            let off = x * channels;
            let r = row[off];
            let g = row[off + 1];
            let b = row[off + 2];
            let a = if channels >= 4 { row[off + 3] } else { 255 };
            rgba.extend_from_slice(&[r, g, b, a]);
        }
    }
    Some((rgba, w as i32, h as i32))
}
