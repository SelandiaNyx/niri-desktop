//! Static image decoding (PNG/JPG/WebP/BMP/GIF/SVG via `libgdk_pixbuf-2.0`) and
//! wallpaper media classification (`Video` vs `Image`).

use std::ffi::{CStr, CString, c_void};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

pub use niridesk_ipc::wallpaper::MediaKind;
use thiserror::Error;

use crate::ffi::pixbuf;

mod managed;
pub(crate) use managed::decode_candidate;

/// Supported static image file extensions (matching `niridesk-sys`).
pub const IMAGE_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "webp", "bmp", "svg", "gif", "avif", "jxl",
];

/// Supported video file extensions (matching `niridesk-sys`).
pub const VIDEO_EXTENSIONS: &[&str] = &["mp4", "webm", "mkv", "mov", "m4v", "avi", "ogv"];

/// Maximum decoded image pixel count guard (~64 megapixels = 256 MiB RGBA8).
const MAX_DECODED_PIXELS: usize = 64 * 1024 * 1024;
/// Maximum compressed wallpaper image file size accepted before invoking `gdk-pixbuf` (64 MiB).
const MAX_COMPRESSED_IMAGE_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum ImageDecodeError {
    #[error("image path contains an interior NUL byte")]
    InvalidPath,

    #[error("image file does not exist: {0}")]
    NotFound(String),

    #[error("image file '{path}' exceeds max compressed size ({bytes} > {max_bytes} bytes)")]
    FileTooLarge {
        path: String,
        bytes: u64,
        max_bytes: u64,
    },

    #[error("gdk-pixbuf failed to decode '{path}': {reason}")]
    DecodeFailed { path: String, reason: String },

    #[error("decoded image has invalid geometry or format ({width}x{height}, channels={channels}, bpc={bits_per_sample})")]
    UnsupportedFormat {
        width: i32,
        height: i32,
        channels: i32,
        bits_per_sample: i32,
    },
}

/// Tightly-packed 8-bit `RGBA` pixel buffer in top-to-bottom row order.
#[derive(Debug, Clone)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Classify a media path as `MediaKind::Image` or `MediaKind::Video` from its file extension
/// (with magic-byte sniffing fallback for extensionless files).
pub fn classify_media_path(path: &Path) -> MediaKind {
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        let lower = ext.to_ascii_lowercase();
        if IMAGE_EXTENSIONS.contains(&lower.as_str()) {
            return MediaKind::Image;
        }
        if VIDEO_EXTENSIONS.contains(&lower.as_str()) {
            return MediaKind::Video;
        }
    }

    if let Ok(header) = read_magic_header(path)
        && looks_like_image_magic(&header)
    {
        return MediaKind::Image;
    }

    MediaKind::Video
}

/// Open a regular file with `O_NONBLOCK` and verify `metadata.is_file()` on the open fd so
/// directories/FIFOs/device nodes can never block. Intentionally omits `O_NOFOLLOW` so user
/// wallpaper symlinks continue to decode seamlessly.
fn open_regular_nonblocking(path: &Path) -> std::io::Result<(std::fs::File, u64)> {
    use std::fs::OpenOptions;
    use std::os::unix::fs::OpenOptionsExt;

    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "path is not a regular file",
        ));
    }
    Ok((file, meta.len()))
}

fn read_magic_header(path: &Path) -> std::io::Result<[u8; 16]> {
    use std::io::Read;
    let (mut file, _) = open_regular_nonblocking(path)?;
    let mut buf = [0_u8; 16];
    let n = file.read(&mut buf)?;
    if n < 4 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "file too short",
        ));
    }
    Ok(buf)
}

/// Fast decompression-bomb preflight on PNG/GIF/WebP-VP8X headers before `gdk-pixbuf` allocates
/// full pixel buffers. Returns `Err((w, h))` when header dimensions are zero or exceed
/// [`MAX_DECODED_PIXELS`].
fn precheck_header_dimensions(header: &[u8]) -> Result<(), (i32, i32)> {
    let check_u64 = |w: u64, h: u64| -> Result<(), (i32, i32)> {
        if w == 0 || h == 0 || w.saturating_mul(h) > MAX_DECODED_PIXELS as u64 {
            return Err((
                w.min(i32::MAX as u64) as i32,
                h.min(i32::MAX as u64) as i32,
            ));
        }
        Ok(())
    };
    // PNG IHDR chunk: 8-byte signature + 4-byte length + "IHDR" + 4-byte BE width + 4-byte BE height.
    if header.len() >= 24
        && header.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a])
        && &header[12..16] == b"IHDR"
    {
        let w = u32::from_be_bytes([header[16], header[17], header[18], header[19]]) as u64;
        let h = u32::from_be_bytes([header[20], header[21], header[22], header[23]]) as u64;
        return check_u64(w, h);
    }
    // GIF87a / GIF89a logical screen descriptor: LE u16 width/height at offsets 6..10.
    if header.len() >= 10 && (header.starts_with(b"GIF87a") || header.starts_with(b"GIF89a")) {
        let w = u16::from_le_bytes([header[6], header[7]]) as u64;
        let h = u16::from_le_bytes([header[8], header[9]]) as u64;
        return check_u64(w, h);
    }
    // WebP extended header (VP8X): 24-bit LE (canvas_w - 1) at 24..27, (canvas_h - 1) at 27..30.
    if header.len() >= 30
        && &header[0..4] == b"RIFF"
        && &header[8..16] == b"WEBPVP8X"
    {
        let w = (u32::from_le_bytes([header[24], header[25], header[26], 0]) + 1) as u64;
        let h = (u32::from_le_bytes([header[27], header[28], header[29], 0]) + 1) as u64;
        return check_u64(w, h);
    }
    Ok(())
}

fn looks_like_image_magic(buf: &[u8; 16]) -> bool {
    // PNG: 89 50 4E 47 0D 0A 1A 0A
    if buf.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
        return true;
    }
    // JPEG: FF D8 FF
    if buf.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return true;
    }
    // WebP: RIFF....WEBP
    if &buf[0..4] == b"RIFF" && &buf[8..12] == b"WEBP" {
        return true;
    }
    // GIF: GIF87a / GIF89a
    if buf.starts_with(b"GIF87a") || buf.starts_with(b"GIF89a") {
        return true;
    }
    // BMP: BM
    if buf.starts_with(b"BM") {
        return true;
    }
    false
}

/// Decode a static image file (PNG, JPEG, WebP, BMP, GIF, SVG, etc.) into tightly packed `RGBA8`.
///
/// Uses `libgdk_pixbuf-2.0` directly without requiring GTK4 initialization or a display server.
pub fn decode_static_image(path: &Path) -> Result<DecodedImage, ImageDecodeError> {
    use std::io::Read;
    let (mut file, file_len) = match open_regular_nonblocking(path) {
        Ok(ok) => ok,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(ImageDecodeError::NotFound(path.display().to_string()));
        }
        Err(err) => {
            return Err(ImageDecodeError::DecodeFailed {
                path: path.display().to_string(),
                reason: err.to_string(),
            });
        }
    };
    if file_len > MAX_COMPRESSED_IMAGE_BYTES {
        return Err(ImageDecodeError::FileTooLarge {
            path: path.display().to_string(),
            bytes: file_len,
            max_bytes: MAX_COMPRESSED_IMAGE_BYTES,
        });
    }
    let mut header = [0_u8; 32];
    let n = file.read(&mut header).unwrap_or(0);
    if let Err((w, h)) = precheck_header_dimensions(&header[..n]) {
        return Err(ImageDecodeError::UnsupportedFormat {
            width: w,
            height: h,
            channels: 0,
            bits_per_sample: 0,
        });
    }
    let c_path =
        CString::new(path.as_os_str().as_bytes()).map_err(|_| ImageDecodeError::InvalidPath)?;

    let mut g_err: *mut pixbuf::GError = std::ptr::null_mut();
    // SAFETY: `c_path` is a valid NUL-terminated path and `g_err` is a valid out-pointer.
    let pb = unsafe { pixbuf::gdk_pixbuf_new_from_file(c_path.as_ptr(), &mut g_err) };
    if pb.is_null() {
        let reason = if !g_err.is_null() {
            // SAFETY: `g_err` was allocated by `gdk_pixbuf_new_from_file`.
            let msg = unsafe {
                let err_ref = &*g_err;
                if err_ref.message.is_null() {
                    format!("GError code {}", err_ref.code)
                } else {
                    CStr::from_ptr(err_ref.message)
                        .to_string_lossy()
                        .into_owned()
                }
            };
            // SAFETY: Freeing `GError` owned by us.
            unsafe { pixbuf::g_error_free(g_err) };
            msg
        } else {
            "unknown decode error".to_string()
        };
        return Err(ImageDecodeError::DecodeFailed {
            path: path.display().to_string(),
            reason,
        });
    }

    // Ensure `pb` is always unreffed even on error paths.
    struct PixbufGuard(*mut pixbuf::GdkPixbuf);
    impl Drop for PixbufGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` is an owned `GdkPixbuf` reference.
                unsafe { pixbuf::g_object_unref(self.0.cast::<c_void>()) };
            }
        }
    }
    let _guard = PixbufGuard(pb);
    // SAFETY: The guard retains the owned pixbuf throughout extraction.
    unsafe { copy_pixels(pb) }
}

/// # Safety
/// The caller holds a non-null GdkPixbuf readable for this entire copy.
unsafe fn copy_pixels(pb: *mut pixbuf::GdkPixbuf) -> Result<DecodedImage, ImageDecodeError> {
    // SAFETY: `pb` is a valid non-null `GdkPixbuf`.
    let (width, height, rowstride, channels, has_alpha, bits_per_sample, pixels) = unsafe {
        (
            pixbuf::gdk_pixbuf_get_width(pb),
            pixbuf::gdk_pixbuf_get_height(pb),
            pixbuf::gdk_pixbuf_get_rowstride(pb),
            pixbuf::gdk_pixbuf_get_n_channels(pb),
            pixbuf::gdk_pixbuf_get_has_alpha(pb) != 0,
            pixbuf::gdk_pixbuf_get_bits_per_sample(pb),
            pixbuf::gdk_pixbuf_get_pixels(pb),
        )
    };

    if width <= 0
        || height <= 0
        || rowstride <= 0
        || bits_per_sample != 8
        || (channels != 3 && channels != 4)
        || pixels.is_null()
    {
        return Err(ImageDecodeError::UnsupportedFormat {
            width,
            height,
            channels,
            bits_per_sample,
        });
    }

    let w = width as usize;
    let h = height as usize;
    let stride = rowstride as usize;
    let ch = channels as usize;
    let pixel_count = w
        .checked_mul(h)
        .filter(|&px| px <= MAX_DECODED_PIXELS)
        .ok_or(ImageDecodeError::UnsupportedFormat {
            width,
            height,
            channels,
            bits_per_sample,
        })?;

    let min_row_bytes = w.checked_mul(ch).ok_or(ImageDecodeError::UnsupportedFormat {
        width,
        height,
        channels,
        bits_per_sample,
    })?;
    if stride < min_row_bytes {
        return Err(ImageDecodeError::UnsupportedFormat {
            width,
            height,
            channels,
            bits_per_sample,
        });
    }

    let src_total = stride
        .checked_mul(h.saturating_sub(1))
        .and_then(|base| base.checked_add(min_row_bytes))
        .ok_or(ImageDecodeError::UnsupportedFormat {
            width,
            height,
            channels,
            bits_per_sample,
        })?;
    // SAFETY: `gdk_pixbuf` guarantees `(height - 1) * rowstride + width * n_channels` readable bytes.
    let src = unsafe { std::slice::from_raw_parts(pixels, src_total) };

    let mut rgba = Vec::with_capacity(pixel_count * 4);
    for y in 0..h {
        let row = &src[y * stride..y * stride + min_row_bytes];
        if ch == 4 && has_alpha {
            rgba.extend_from_slice(row);
        } else if ch == 4 {
            for px in row.as_chunks::<4>().0 {
                rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
            }
        } else {
            for px in row.as_chunks::<3>().0 {
                rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
            }
        }
    }

    Ok(DecodedImage {
        width: width as u32,
        height: height as u32,
        rgba,
    })
}

/// Generate a tiny valid 2x2 RGBA PNG in memory (useful for headless tests & `--self-test`).
pub fn build_test_png_2x2() -> Vec<u8> {
    // Minimal uncompressed (zlib stored block) 2x2 RGBA PNG with known colors:
    // (0,0)=#39c5bb, (1,0)=#ff0088, (0,1)=#112233, (1,1)=#ffffff
    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFF_u32;
        for &b in data {
            crc ^= u32::from(b);
            for _ in 0..8 {
                if crc & 1 != 0 {
                    crc = (crc >> 1) ^ 0xEDB8_8320;
                } else {
                    crc >>= 1;
                }
            }
        }
        !crc
    }

    fn adler32(data: &[u8]) -> u32 {
        let mut a = 1_u32;
        let mut b = 0_u32;
        for &byte in data {
            a = (a + u32::from(byte)) % 65_521;
            b = (b + a) % 65_521;
        }
        (b << 16) | a
    }

    fn push_chunk(out: &mut Vec<u8>, tag: &[u8; 4], payload: &[u8]) {
        out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        let start = out.len();
        out.extend_from_slice(tag);
        out.extend_from_slice(payload);
        let crc = crc32(&out[start..]);
        out.extend_from_slice(&crc.to_be_bytes());
    }

    let mut png = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

    // IHDR: 2x2, 8-bit RGBA (color_type = 6)
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&2_u32.to_be_bytes());
    ihdr.extend_from_slice(&2_u32.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    push_chunk(&mut png, b"IHDR", &ihdr);

    // Scanlines: filter byte (0) + 2 RGBA pixels per row
    let raw: [u8; 18] = [
        0, 0x39, 0xc5, 0xbb, 0xff, 0xff, 0x00, 0x88, 0xff, // row 0
        0, 0x11, 0x22, 0x33, 0xff, 0xff, 0xff, 0xff, 0xff, // row 1
    ];
    let len = raw.len() as u16;
    let nlen = !len;
    let mut zlib = Vec::with_capacity(2 + 5 + raw.len() + 4);
    zlib.extend_from_slice(&[0x78, 0x01]); // zlib header
    zlib.push(0x01); // final stored block
    zlib.extend_from_slice(&len.to_le_bytes());
    zlib.extend_from_slice(&nlen.to_le_bytes());
    zlib.extend_from_slice(&raw);
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());
    push_chunk(&mut png, b"IDAT", &zlib);

    push_chunk(&mut png, b"IEND", &[]);
    png
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_common_video_and_image_extensions() {
        assert_eq!(classify_media_path(Path::new("loop.mp4")), MediaKind::Video);
        assert_eq!(classify_media_path(Path::new("scene.WEBM")), MediaKind::Video);
        assert_eq!(classify_media_path(Path::new("miku.png")), MediaKind::Image);
        assert_eq!(classify_media_path(Path::new("bg.JPG")), MediaKind::Image);
        assert_eq!(classify_media_path(Path::new("bg.webp")), MediaKind::Image);
    }

    fn image_fixture() -> niridesk_fs::transaction::PrivateStage {
        let root = niridesk_fs::private_runtime_or_temp_dir("").unwrap();
        niridesk_fs::transaction::Directory::open(&root, niridesk_fs::effective_uid())
            .unwrap()
            .private_stage("image-test")
            .unwrap()
    }

    #[test]
    fn decodes_generated_png_via_gdk_pixbuf_headless() {
        let mut fixture = image_fixture();
        let name = Path::new("sample.png");
        fixture.create_input(name, &build_test_png_2x2()).unwrap();
        fixture.seal().unwrap();
        let decoded = decode_static_image(&fixture.path().join(name)).unwrap();

        assert_eq!(decoded.width, 2);
        assert_eq!(decoded.height, 2);
        assert_eq!(decoded.rgba.len(), 16);
        assert_eq!(&decoded.rgba[0..4], &[0x39, 0xc5, 0xbb, 0xff]);
        assert_eq!(&decoded.rgba[4..8], &[0xff, 0x00, 0x88, 0xff]);
    }

    #[test]
    fn decode_static_image_rejects_directories_and_png_ihdr_bombs_before_pixbuf() {
        let mut fixture = image_fixture();

        assert!(matches!(
            decode_static_image(fixture.path()),
            Err(ImageDecodeError::DecodeFailed { .. })
        ));

        // Synthetic PNG header claiming 16384x16384 (268 MP > 64 MP limit).
        let mut bomb = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        bomb.extend_from_slice(&13_u32.to_be_bytes());
        bomb.extend_from_slice(b"IHDR");
        bomb.extend_from_slice(&16_384_u32.to_be_bytes());
        bomb.extend_from_slice(&16_384_u32.to_be_bytes());
        bomb.extend_from_slice(&[8, 6, 0, 0, 0]);
        let name = Path::new("bomb.png");
        fixture.create_input(name, &bomb).unwrap();
        fixture.seal().unwrap();
        let bomb_path = fixture.path().join(name);
        assert!(matches!(
            decode_static_image(&bomb_path),
            Err(ImageDecodeError::UnsupportedFormat {
                width: 16_384,
                height: 16_384,
                ..
            })
        ));
    }

    #[test]
    fn classify_media_path_does_not_block_on_directory() {
        let fixture = image_fixture();
        assert_eq!(classify_media_path(fixture.path()), MediaKind::Video);
    }
}
