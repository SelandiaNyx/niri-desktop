//! Shared checked `gdk_pixbuf::Pixbuf` -> tightly packed RGBA8 decoder for `niridesk-shell`.
//!
//! What this file owns:
//! - Converting 1-channel grayscale, 2-channel gray+alpha, 3-channel RGB, and 4-channel RGBA
//!   8-bit pixbuf rows into tightly packed RGBA8 bytes with overflow-checked bounds validation
//!   (eliminating the `n_channels().max(3)` out-of-bounds read/panic class across Shell).
//! - Single audited `unsafe { pb.pixels() }` access point in `niridesk-shell`.
//! - Bounded, symlink-rejecting regular-file image loading (`64 MiB` cap for wallpaper color
//!   extraction, custom cap for album art) via `O_NONBLOCK | O_NOFOLLOW` single-open reads.
//!
//! What this file does NOT own: wallpaper color extraction (`daemon/domain_pipelines/`), SNI
//! tray icon resizing (`daemon/stage_rail_bridge/`), or SVG rasterization (`surfaces/rail/`).

use std::path::Path;

/// Hard pre-decode regular-file ceiling (`64 MiB`) for static wallpaper color extraction.
pub(crate) const MAX_WALLPAPER_COLOR_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// Convert packed 8-bit `gdk_pixbuf` pixel rows (`1`, `2`, `3`, or `4` channels) into tightly
/// packed RGBA8 bytes with checked arithmetic and strict rowstride/buffer validation.
pub(crate) fn pixbuf_rows_to_rgba_checked(
    raw: &[u8],
    w: usize,
    h: usize,
    channels: usize,
    rowstride: usize,
) -> Option<Vec<u8>> {
    if w == 0 || h == 0 || !matches!(channels, 1..=4) {
        return None;
    }
    let row_bytes = w.checked_mul(channels)?;
    if rowstride < row_bytes {
        return None;
    }
    let required = rowstride.checked_mul(h - 1)?.checked_add(row_bytes)?;
    if raw.len() < required {
        return None;
    }
    let rgba_cap = w.checked_mul(h)?.checked_mul(4)?;
    let mut rgba = Vec::with_capacity(rgba_cap);
    for y in 0..h {
        let row = &raw[y * rowstride..y * rowstride + row_bytes];
        match channels {
            1 => {
                for &luma in row {
                    rgba.extend_from_slice(&[luma, luma, luma, 255]);
                }
            }
            2 => {
                for chunk in row.as_chunks::<2>().0 {
                    let luma = chunk[0];
                    rgba.extend_from_slice(&[luma, luma, luma, chunk[1]]);
                }
            }
            3 => {
                for chunk in row.as_chunks::<3>().0 {
                    rgba.extend_from_slice(&[chunk[0], chunk[1], chunk[2], 255]);
                }
            }
            4 => {
                rgba.extend_from_slice(row);
            }
            _ => return None,
        }
    }
    Some(rgba)
}

/// Read an 8-bit `gdk_pixbuf::Pixbuf` into tightly packed RGBA8 bytes `(rgba, width, height)`.
pub(crate) fn pixbuf_to_rgba_checked(
    pb: &gtk4::gdk_pixbuf::Pixbuf,
) -> Option<(Vec<u8>, usize, usize)> {
    if pb.bits_per_sample() != 8 {
        return None;
    }
    let w = usize::try_from(pb.width()).ok()?;
    let h = usize::try_from(pb.height()).ok()?;
    let channels = usize::try_from(pb.n_channels()).ok()?;
    let rowstride = usize::try_from(pb.rowstride()).ok()?;
    // SAFETY: Reading immutable pixel slice owned by `pb` while `pb` stays alive.
    let raw = unsafe { pb.pixels() };
    let rgba = pixbuf_rows_to_rgba_checked(raw, w, h, channels, rowstride)?;
    Some((rgba, w, h))
}

/// Decode a bounded regular image file into tightly packed RGBA8 bytes scaled within `max_w × max_h`.
///
/// Opens the target once via `niridesk_sys::fs_safe::read_bytes_bounded_strict` with
/// `O_NONBLOCK | O_NOFOLLOW` so symlinks, FIFOs, devices, directories, and oversized files are
/// rejected without a metadata-to-decode TOCTOU window.
pub(crate) fn decode_file_to_rgba_bounded(
    path: &Path,
    max_w: i32,
    max_h: i32,
    max_bytes: u64,
) -> Option<(Vec<u8>, u32, u32)> {
    let cap = usize::try_from(max_bytes).ok()?;
    let bytes = niridesk_sys::fs_safe::read_bytes_bounded_strict(path, cap, true).ok()?;
    if bytes.is_empty() {
        return None;
    }
    let stream = gtk4::gio::MemoryInputStream::from_bytes(&glib::Bytes::from_owned(bytes));
    let pb = gtk4::gdk_pixbuf::Pixbuf::from_stream_at_scale(
        &stream,
        max_w,
        max_h,
        true,
        gtk4::gio::Cancellable::NONE,
    )
    .ok()?;
    let (rgba, w, h) = pixbuf_to_rgba_checked(&pb)?;
    Some((rgba, u32::try_from(w).ok()?, u32::try_from(h).ok()?))
}

#[cfg(test)]
mod tests {
    use super::decode_file_to_rgba_bounded;
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(1);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let seq = SEQ.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "niridesk-pixbuf-rgba-{}-{seq}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).expect("create temp dir");
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn decode_file_to_rgba_bounded_decodes_regular_and_rejects_symlink_and_oversized() {
        let dir = TempDir::new();
        // Minimal 1x1 red binary PPM (P6) decoded cleanly without PNG/zlib overhead.
        let ppm = b"P6\n1 1\n255\n\xff\x00\x00";
        let regular = dir.0.join("pixel.ppm");
        let link = dir.0.join("pixel-link.ppm");
        let empty = dir.0.join("empty.ppm");
        std::fs::write(&regular, ppm).expect("write ppm");
        std::fs::write(&empty, b"").expect("write empty");
        symlink(&regular, &link).expect("create symlink");

        let (rgba, w, h) = decode_file_to_rgba_bounded(&regular, 16, 16, 1024)
            .expect("regular file must decode");
        assert_eq!((w, h), (16, 16));
        assert_eq!(rgba.len(), 16 * 16 * 4);
        assert!(rgba.as_chunks::<4>().0.iter().all(|px| *px == [255, 0, 0, 255]));

        assert_eq!(decode_file_to_rgba_bounded(&link, 16, 16, 1024), None);
        assert_eq!(decode_file_to_rgba_bounded(&empty, 16, 16, 1024), None);
        assert_eq!(decode_file_to_rgba_bounded(&regular, 16, 16, 4), None);
        assert_eq!(decode_file_to_rgba_bounded(&dir.0, 16, 16, 1024), None);
    }
}
