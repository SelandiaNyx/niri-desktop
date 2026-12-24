//! Zero-`gdk-pixbuf` / zero-`libglycin` static image decoder and procedural fallback generator.
//!
//! # Responsibilities
//! - Sniffs image format strictly via magic bytes ([`ImageFormat`]) with extension fallback for
//!   [`load_static_image_rgba`].
//! - Decodes PNG via runtime `dlopen("libpng16.so.16")` simplified API (`png_image_*`), JPEG via
//!   runtime `dlopen("libturbojpeg.so.0")` (`tjInitDecompress` / `tjDecompressHeader3` /
//!   `tjDecompress2`), and WebP via runtime `dlopen("libwebp.so.7")` (`WebPGetInfo` /
//!   `WebPDecodeRGBA` / `WebPFree`), enforcing [`MAX_DECODED_PIXELS`] (64 MP) and
//!   [`MAX_COMPRESSED_FILE_BYTES`] (128 MiB) against decompression bombs BEFORE pixel allocation.
//! - Synthesizes deterministic zero-I/O wallpaper textures via
//!   [`generate_procedural_wallpaper_rgba`] for instant smoke testing or missing wallpaper fallback.
//!
//! # Non-Responsibilities
//! - Does NOT initialize GTK4, GDK4, `gdk-pixbuf`, `libglycin`, or `libmpv`.
//! - Does NOT decode animated/vector/next-gen formats (SVG/GIF/AVIF/JXL) — returns explicit errors
//!   so `niridesk-shell` can gracefully fall back to GTK4.
//!
//! # Safety & Invariants
//! - `PngImage` layout verified against `/usr/include/libpng16/png.h` (`size_of == 104`,
//!   exact field offsets asserted at compile time).
//! - TurboJPEG constants (`TJPF_RGBA = 7`, `TJFLAG_FASTDCT = 2048`, `TJSAMP_444 = 0`) and
//!   function signatures verified directly against `/usr/include/turbojpeg.h`.
//! - Always invokes `png_image_free` / `tjDestroy` / `WebPFree` on every return path.

#![allow(non_camel_case_types, dead_code)]

use std::ffi::{CStr, CString, c_char, c_int, c_uchar, c_ulong, c_void};
use std::path::Path;

use niridesk_design::ResolvedTheme;

use super::DynLib;

/// Hard safety cap against malformed huge dimensions / decompression bombs (64 megapixels).
pub const MAX_DECODED_PIXELS: usize = 64 * 1024 * 1024;

/// Hard cap on compressed JPEG/WebP file bytes read into memory (128 MiB).
pub const MAX_COMPRESSED_FILE_BYTES: u64 = 128 * 1024 * 1024;

const PNG_IMAGE_VERSION: u32 = 1;
const PNG_FORMAT_RGBA: u32 = 3;

// Verified directly against `/usr/include/turbojpeg.h`.
const TJPF_RGBA: c_int = 7;
const TJFLAG_FASTDCT: c_int = 2048;
#[cfg(test)]
const TJSAMP_444: c_int = 0;

/// Decoded tightly packed sRGB `RGBA8` pixel buffer (top-down row order).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedRgbaImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Detected container format from file magic bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    Png,
    Webp,
    Jpeg,
    Unknown,
}

/// Sniff image format from leading magic bytes.
pub fn sniff_image_format(bytes: &[u8]) -> ImageFormat {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        ImageFormat::Png
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        ImageFormat::Webp
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        ImageFormat::Jpeg
    } else {
        ImageFormat::Unknown
    }
}

/// `png_image` ABI matching `/usr/include/libpng16/png.h` (104 bytes on x86_64 Linux).
#[repr(C)]
struct PngImage {
    opaque: *mut c_void,
    version: u32,
    width: u32,
    height: u32,
    format: u32,
    flags: u32,
    colormap_entries: u32,
    warning_or_error: u32,
    message: [c_char; 64],
}

const _: () = assert!(std::mem::size_of::<PngImage>() == 104);
const _: () = assert!(std::mem::offset_of!(PngImage, version) == 8);
const _: () = assert!(std::mem::offset_of!(PngImage, width) == 12);
const _: () = assert!(std::mem::offset_of!(PngImage, height) == 16);
const _: () = assert!(std::mem::offset_of!(PngImage, format) == 20);
const _: () = assert!(std::mem::offset_of!(PngImage, warning_or_error) == 32);
const _: () = assert!(std::mem::offset_of!(PngImage, message) == 36);

impl PngImage {
    fn zeroed_v1() -> Self {
        Self {
            opaque: std::ptr::null_mut(),
            version: PNG_IMAGE_VERSION,
            width: 0,
            height: 0,
            format: 0,
            flags: 0,
            colormap_entries: 0,
            warning_or_error: 0,
            message: [0; 64],
        }
    }

    fn message_string(&self) -> String {
        // SAFETY: `self.message` is a fixed 64-byte buffer populated by libpng (we also force
        // NUL-termination at byte 63 before reading).
        let mut copy = self.message;
        copy[63] = 0;
        unsafe { CStr::from_ptr(copy.as_ptr()) }
            .to_string_lossy()
            .into_owned()
    }
}

/// Returns `true` when `path`'s extension is one of the static formats decoded natively by
/// `niridesk-stage` (`.png`, `.jpg`, `.jpeg`, `.webp`).
pub fn is_supported_static_image_path(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .as_deref(),
        Some("png" | "jpg" | "jpeg" | "webp")
    )
}

/// Probe runtime availability of `libpng16.so.16`, `libturbojpeg.so.0`, and `libwebp.so.7`.
pub fn probe_image_codecs() -> Vec<(&'static str, Result<(), String>)> {
    ["libpng16.so.16", "libturbojpeg.so.0", "libwebp.so.7"]
        .into_iter()
        .map(|soname| (soname, DynLib::open(soname).map(|_| ())))
        .collect()
}

/// Decode a static PNG, JPEG, or WebP wallpaper file into tightly packed `RGBA8` pixels.
///
/// Dispatches strictly by leading magic bytes with lowercase extension fallback. Returns crisp
/// errors for unsupported formats (such as SVG, GIF, AVIF, JXL), missing files, oversized images
/// (`> MAX_DECODED_PIXELS`), or missing runtime codec libraries.
pub fn load_static_image_rgba(path: &Path) -> Result<DecodedRgbaImage, String> {
    let header = read_header(path, 16)?;
    let fmt = match sniff_image_format(&header) {
        ImageFormat::Unknown => match path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .as_deref()
        {
            Some("png") => ImageFormat::Png,
            Some("jpg" | "jpeg") => ImageFormat::Jpeg,
            Some("webp") => ImageFormat::Webp,
            _ => ImageFormat::Unknown,
        },
        detected => detected,
    };

    match fmt {
        ImageFormat::Png => decode_png_file(path),
        ImageFormat::Jpeg => decode_jpeg_rgba_via_turbojpeg(path),
        ImageFormat::Webp => decode_webp_file(path),
        ImageFormat::Unknown => Err(format!(
            "unsupported static image format for '{}' (niridesk-stage supports PNG, JPEG, WebP)",
            path.display()
        )),
    }
}

/// Backward-compatible alias for [`load_static_image_rgba`].
pub fn decode_image_file(path: &Path) -> Result<DecodedRgbaImage, String> {
    load_static_image_rgba(path)
}

fn read_bounded_file(path: &Path) -> Result<Vec<u8>, String> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;

    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .map_err(|err| format!("failed to open '{}': {err}", path.display()))?;
    let meta = file
        .metadata()
        .map_err(|err| format!("failed to stat '{}': {err}", path.display()))?;
    if !meta.is_file() {
        return Err(format!(
            "refusing non-regular image file '{}'",
            path.display()
        ));
    }
    if meta.len() > MAX_COMPRESSED_FILE_BYTES {
        return Err(format!(
            "image file '{}' ({} bytes) exceeds safety limit ({MAX_COMPRESSED_FILE_BYTES} bytes)",
            path.display(),
            meta.len()
        ));
    }
    let cap = usize::try_from(meta.len())
        .unwrap_or(64 * 1024)
        .min(MAX_COMPRESSED_FILE_BYTES as usize);
    let mut buf = Vec::with_capacity(cap);
    file.take(MAX_COMPRESSED_FILE_BYTES.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|err| format!("failed to read '{}': {err}", path.display()))?;
    if buf.len() as u64 > MAX_COMPRESSED_FILE_BYTES {
        return Err(format!(
            "image file '{}' exceeds safety limit ({MAX_COMPRESSED_FILE_BYTES} bytes)",
            path.display()
        ));
    }
    Ok(buf)
}

fn read_header(path: &Path, len: usize) -> Result<Vec<u8>, String> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;

    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .map_err(|err| format!("failed to open '{}': {err}", path.display()))?;
    let meta = file
        .metadata()
        .map_err(|err| format!("failed to stat '{}': {err}", path.display()))?;
    if !meta.is_file() {
        return Err(format!(
            "refusing non-regular image file '{}'",
            path.display()
        ));
    }
    if meta.len() > MAX_COMPRESSED_FILE_BYTES {
        return Err(format!(
            "image file '{}' ({} bytes) exceeds safety limit ({MAX_COMPRESSED_FILE_BYTES} bytes)",
            path.display(),
            meta.len()
        ));
    }
    let mut buf = vec![0u8; len];
    let n = file
        .read(&mut buf)
        .map_err(|err| format!("failed to read header of '{}': {err}", path.display()))?;
    buf.truncate(n);
    Ok(buf)
}

fn decode_png_file(path: &Path) -> Result<DecodedRgbaImage, String> {
    let lib = DynLib::open("libpng16.so.16")?;
    // SAFETY: Function signatures match `/usr/include/libpng16/png.h` on x86_64 Linux.
    let (begin_read, finish_read, free_img): (
        unsafe extern "C" fn(*mut PngImage, *const c_char) -> c_int,
        unsafe extern "C" fn(*mut PngImage, *const c_void, *mut c_void, i32, *mut c_void) -> c_int,
        unsafe extern "C" fn(*mut PngImage),
    ) = unsafe {
        (
            lib.symbol_fn("png_image_begin_read_from_file")?,
            lib.symbol_fn("png_image_finish_read")?,
            lib.symbol_fn("png_image_free")?,
        )
    };

    let c_path = CString::new(path.as_os_str().as_encoded_bytes())
        .map_err(|_| format!("invalid NUL byte in path '{}'", path.display()))?;
    let mut img = PngImage::zeroed_v1();

    // SAFETY: `img` is zero-initialized with `version = PNG_IMAGE_VERSION` and `opaque = NULL`;
    // `c_path` is valid and NUL-terminated.
    let ok = unsafe { begin_read(&mut img, c_path.as_ptr()) };
    if ok == 0 {
        let msg = img.message_string();
        // SAFETY: Always safe to free `img` after initialization.
        unsafe { free_img(&mut img) };
        return Err(format!("libpng begin_read failed for '{}': {msg}", path.display()));
    }

    let w = img.width as usize;
    let h = img.height as usize;
    let pixels = w
        .checked_mul(h)
        .ok_or_else(|| "PNG dimensions overflow usize".to_string())?;
    if pixels == 0 || pixels > MAX_DECODED_PIXELS {
        unsafe { free_img(&mut img) };
        return Err(format!(
            "PNG dimensions {}x{} exceed safety limit ({MAX_DECODED_PIXELS} pixels)",
            img.width, img.height
        ));
    }

    let byte_len = pixels
        .checked_mul(4)
        .ok_or_else(|| "PNG RGBA buffer size overflow".to_string())?;
    img.format = PNG_FORMAT_RGBA;
    let mut rgba = vec![0u8; byte_len];
    let row_stride = (w * 4) as i32;

    // SAFETY: `rgba` holds exact `width * height * 4` bytes and `row_stride` matches tightly
    // packed top-down RGBA8 layout. `png_image_finish_read` frees `img.opaque` automatically.
    let finish_ok = unsafe {
        finish_read(
            &mut img,
            std::ptr::null(),
            rgba.as_mut_ptr().cast::<c_void>(),
            row_stride,
            std::ptr::null_mut(),
        )
    };
    if finish_ok == 0 || (img.warning_or_error & 0x03) > 1 {
        let msg = img.message_string();
        // SAFETY: `img` was initialized by `png_image_begin_read_from_memory` and `free_img`
        // releases any remaining libpng-owned opaque state safely even after `finish_read` error.
        unsafe { free_img(&mut img) };
        return Err(format!("libpng finish_read failed for '{}': {msg}", path.display()));
    }

    Ok(DecodedRgbaImage {
        width: img.width,
        height: img.height,
        rgba,
    })
}

struct TjHandleGuard {
    handle: *mut c_void,
    destroy_fn: unsafe extern "C" fn(*mut c_void) -> c_int,
}

impl Drop for TjHandleGuard {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: `self.handle` was created by `tjInitDecompress` / `tjInitCompress`.
            unsafe {
                let _ = (self.destroy_fn)(self.handle);
            }
            self.handle = std::ptr::null_mut();
        }
    }
}

fn tj_error_string(
    err_fn: unsafe extern "C" fn(*mut c_void) -> *mut c_char,
    handle: *mut c_void,
) -> String {
    // SAFETY: `tjGetErrorStr2` returns a valid NUL-terminated static or handle-local string.
    let ptr = unsafe { err_fn(handle) };
    if ptr.is_null() {
        "unknown TurboJPEG error".to_string()
    } else {
        unsafe { CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned()
    }
}

type TjInitFn = unsafe extern "C" fn() -> *mut c_void;
type TjDecompressHeader3Fn = unsafe extern "C" fn(
    *mut c_void,
    *const c_uchar,
    c_ulong,
    *mut c_int,
    *mut c_int,
    *mut c_int,
    *mut c_int,
) -> c_int;
type TjDecompress2Fn = unsafe extern "C" fn(
    *mut c_void,
    *const c_uchar,
    c_ulong,
    *mut c_uchar,
    c_int,
    c_int,
    c_int,
    c_int,
    c_int,
) -> c_int;
type TjDestroyFn = unsafe extern "C" fn(*mut c_void) -> c_int;
type TjGetErrorStr2Fn = unsafe extern "C" fn(*mut c_void) -> *mut c_char;
#[cfg(test)]
type TjCompress2Fn = unsafe extern "C" fn(
    *mut c_void,
    *const c_uchar,
    c_int,
    c_int,
    c_int,
    c_int,
    *mut *mut c_uchar,
    *mut c_ulong,
    c_int,
    c_int,
    c_int,
) -> c_int;
#[cfg(test)]
type TjFreeFn = unsafe extern "C" fn(*mut c_uchar);

/// Decode a JPEG file to tightly packed top-down `RGBA8` pixels via runtime `dlopen("libturbojpeg.so.0")`.
pub fn decode_jpeg_rgba_via_turbojpeg(path: &Path) -> Result<DecodedRgbaImage, String> {
    let data = read_bounded_file(path)?;
    let lib = DynLib::open("libturbojpeg.so.0")?;
    // SAFETY: Signatures match `/usr/include/turbojpeg.h` on x86_64 Linux.
    let (init_dec, dec_hdr3, dec2, destroy, err_str2): (
        TjInitFn,
        TjDecompressHeader3Fn,
        TjDecompress2Fn,
        TjDestroyFn,
        TjGetErrorStr2Fn,
    ) = unsafe {
        (
            lib.symbol_fn("tjInitDecompress")?,
            lib.symbol_fn("tjDecompressHeader3")?,
            lib.symbol_fn("tjDecompress2")?,
            lib.symbol_fn("tjDestroy")?,
            lib.symbol_fn("tjGetErrorStr2")?,
        )
    };

    // SAFETY: `tjInitDecompress` takes no parameters and returns NULL on failure.
    let raw_handle = unsafe { init_dec() };
    if raw_handle.is_null() {
        return Err(format!(
            "libturbojpeg tjInitDecompress failed for '{}': {}",
            path.display(),
            tj_error_string(err_str2, std::ptr::null_mut())
        ));
    }
    let guard = TjHandleGuard {
        handle: raw_handle,
        destroy_fn: destroy,
    };

    let mut w: c_int = 0;
    let mut h: c_int = 0;
    let mut subsamp: c_int = 0;
    let mut colorspace: c_int = 0;
    // SAFETY: `data` is readable for `data.len()` bytes; output integers are valid locals.
    let hdr_rc = unsafe {
        dec_hdr3(
            guard.handle,
            data.as_ptr(),
            data.len() as c_ulong,
            &mut w,
            &mut h,
            &mut subsamp,
            &mut colorspace,
        )
    };
    if hdr_rc != 0 {
        return Err(format!(
            "libturbojpeg header decode failed for '{}': {}",
            path.display(),
            tj_error_string(err_str2, guard.handle)
        ));
    }
    if w <= 0 || h <= 0 {
        return Err(format!(
            "invalid JPEG dimensions {w}x{h} in '{}'",
            path.display()
        ));
    }

    let pixels = (w as usize)
        .checked_mul(h as usize)
        .ok_or_else(|| "JPEG dimensions overflow usize".to_string())?;
    if pixels > MAX_DECODED_PIXELS {
        return Err(format!(
            "JPEG dimensions {w}x{h} exceed safety limit ({MAX_DECODED_PIXELS} pixels)"
        ));
    }
    let byte_len = pixels
        .checked_mul(4)
        .ok_or_else(|| "JPEG RGBA buffer size overflow".to_string())?;
    let pitch = w
        .checked_mul(4)
        .ok_or_else(|| "JPEG row pitch overflow c_int".to_string())?;
    let mut rgba = vec![0u8; byte_len];

    // SAFETY: `rgba` is sized exactly `w * h * 4` matching `pitch = w * 4` and `TJPF_RGBA`
    // (alpha guaranteed opaque 255 by libjpeg-turbo).
    let dec_rc = unsafe {
        dec2(
            guard.handle,
            data.as_ptr(),
            data.len() as c_ulong,
            rgba.as_mut_ptr(),
            w,
            pitch,
            h,
            TJPF_RGBA,
            TJFLAG_FASTDCT,
        )
    };
    if dec_rc != 0 {
        return Err(format!(
            "libturbojpeg decompress failed for '{}': {}",
            path.display(),
            tj_error_string(err_str2, guard.handle)
        ));
    }

    Ok(DecodedRgbaImage {
        width: w as u32,
        height: h as u32,
        rgba,
    })
}

struct WebpBufGuard {
    ptr: *mut u8,
    free_fn: unsafe extern "C" fn(*mut c_void),
}

impl Drop for WebpBufGuard {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            // SAFETY: `self.ptr` was allocated by `WebPDecodeRGBA` and has not been freed yet.
            unsafe { (self.free_fn)(self.ptr.cast::<c_void>()) };
            self.ptr = std::ptr::null_mut();
        }
    }
}

fn decode_webp_file(path: &Path) -> Result<DecodedRgbaImage, String> {
    let data = read_bounded_file(path)?;
    let lib = DynLib::open("libwebp.so.7")?;
    // SAFETY: Signatures match `/usr/include/webp/decode.h` and `/usr/include/webp/types.h`.
    let (webp_get_info, webp_decode_rgba, webp_free): (
        unsafe extern "C" fn(*const u8, usize, *mut c_int, *mut c_int) -> c_int,
        unsafe extern "C" fn(*const u8, usize, *mut c_int, *mut c_int) -> *mut u8,
        unsafe extern "C" fn(*mut c_void),
    ) = unsafe {
        (
            lib.symbol_fn("WebPGetInfo")?,
            lib.symbol_fn("WebPDecodeRGBA")?,
            lib.symbol_fn("WebPFree")?,
        )
    };

    let mut info_w: c_int = 0;
    let mut info_h: c_int = 0;
    // SAFETY: `data` slice is valid for `data.len()` bytes; `info_w` and `info_h` are writable locals.
    let info_ok = unsafe { webp_get_info(data.as_ptr(), data.len(), &mut info_w, &mut info_h) };
    if info_ok == 0 || info_w <= 0 || info_h <= 0 {
        return Err(format!(
            "invalid WebP header or dimensions {info_w}x{info_h} in '{}'",
            path.display()
        ));
    }
    let header_pixels = (info_w as usize)
        .checked_mul(info_h as usize)
        .ok_or_else(|| "WebP header dimensions overflow".to_string())?;
    if header_pixels > MAX_DECODED_PIXELS {
        return Err(format!(
            "WebP dimensions {info_w}x{info_h} exceed safety limit ({MAX_DECODED_PIXELS} pixels)"
        ));
    }
    if header_pixels.checked_mul(4).is_none() {
        return Err("WebP RGBA buffer size overflow".to_string());
    }

    let mut w: c_int = 0;
    let mut h: c_int = 0;
    // SAFETY: `data` slice is valid for `data.len()` bytes; `w` and `h` are writable locals,
    // and header dimensions were pre-validated against `MAX_DECODED_PIXELS` above.
    let ptr = unsafe { webp_decode_rgba(data.as_ptr(), data.len(), &mut w, &mut h) };
    if ptr.is_null() {
        return Err(format!("libwebp WebPDecodeRGBA failed for '{}'", path.display()));
    }
    let guard = WebpBufGuard {
        ptr,
        free_fn: webp_free,
    };
    if w <= 0 || h <= 0 {
        return Err(format!("invalid decoded WebP dimensions {w}x{h}"));
    }

    let pixels = (w as usize)
        .checked_mul(h as usize)
        .ok_or_else(|| "WebP dimensions overflow".to_string())?;
    if pixels > MAX_DECODED_PIXELS {
        return Err(format!(
            "WebP dimensions {w}x{h} exceed safety limit ({MAX_DECODED_PIXELS} pixels)"
        ));
    }
    let byte_len = pixels
        .checked_mul(4)
        .ok_or_else(|| "WebP RGBA buffer size overflow".to_string())?;
    // SAFETY: `WebPDecodeRGBA` returns a valid `w * h * 4`-byte buffer freed by `guard`'s Drop.
    let rgba = unsafe { std::slice::from_raw_parts(guard.ptr, byte_len) }.to_vec();
    drop(guard);

    Ok(DecodedRgbaImage {
        width: w as u32,
        height: h as u32,
        rgba,
    })
}

/// Generate a crisp, zero-I/O procedural atmospheric wallpaper derived from `theme`.
///
/// Used as an instant fallback when no image file is supplied (and inside headless smoke tests)
/// so Snell refraction and Fresnel highlights always have meaningful multi-frequency content.
pub fn generate_procedural_wallpaper_rgba(
    width: u32,
    height: u32,
    theme: &ResolvedTheme,
) -> DecodedRgbaImage {
    let w = width.clamp(1, 4096);
    let h = height.clamp(1, 4096);
    let mut rgba = vec![0u8; (w as usize) * (h as usize) * 4];

    let bg = theme.roles.background;
    let card = theme.roles.surface_high;
    let accent = theme.roles.accent;
    let secondary = theme.roles.secondary;

    let inv_w = 1.0 / (w.max(1) as f32);
    let inv_h = 1.0 / (h.max(1) as f32);

    for y in 0..h {
        let v = y as f32 * inv_h;
        for x in 0..w {
            let u = x as f32 * inv_w;

            // Smooth atmospheric gradient + diagonal ribbon bands for clear refraction visibility.
            let g1 = (u * 0.7 + v * 0.3).clamp(0.0, 1.0).powf(1.2);
            let glow_a = (-(u - 0.22).powi(2) * 9.0 - (v - 0.30).powi(2) * 9.0).exp();
            let glow_b = (-(u - 0.78).powi(2) * 7.5 - (v - 0.68).powi(2) * 7.5).exp();
            let rib = 0.5 + 0.5 * ((u * 18.0 + v * 9.0) * std::f32::consts::PI).sin();
            let wave = (0.04 * rib * (0.4 + 0.6 * glow_a + 0.4 * glow_b)).clamp(0.0, 0.18);

            let mix_ch = |a: u8, b: u8, c: u8, d: u8| -> u8 {
                let base = f32::from(a) * (1.0 - g1) + f32::from(b) * g1;
                let with_glows = base
                    + (f32::from(c) - base) * (glow_a * 0.55)
                    + (f32::from(d) - base) * (glow_b * 0.45);
                let out = with_glows + (255.0 - with_glows) * wave;
                out.round().clamp(0.0, 255.0) as u8
            };

            let off = ((y as usize) * (w as usize) + (x as usize)) * 4;
            rgba[off] = mix_ch(bg.r, card.r, accent.r, secondary.r);
            rgba[off + 1] = mix_ch(bg.g, card.g, accent.g, secondary.g);
            rgba[off + 2] = mix_ch(bg.b, card.b, accent.b, secondary.b);
            rgba[off + 3] = 255;
        }
    }

    DecodedRgbaImage {
        width: w,
        height: h,
        rgba,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_design::{ColorMode, EyeCareMode, default_preset};

    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFF_u32;
        for &byte in data {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            }
        }
        !crc
    }

    fn adler32(data: &[u8]) -> u32 {
        let mut s1 = 1u32;
        let mut s2 = 0u32;
        for &b in data {
            s1 = (s1 + u32::from(b)) % 65_521;
            s2 = (s2 + s1) % 65_521;
        }
        (s2 << 16) | s1
    }

    fn push_png_chunk(out: &mut Vec<u8>, tag: &[u8; 4], payload: &[u8]) {
        out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        out.extend_from_slice(tag);
        out.extend_from_slice(payload);
        let mut crc_input = Vec::with_capacity(4 + payload.len());
        crc_input.extend_from_slice(tag);
        crc_input.extend_from_slice(payload);
        out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
    }

    /// Pure-Rust uncompressed RGBA8 PNG encoder for deterministic `libpng16` unit testing.
    fn build_uncompressed_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
        assert_eq!(rgba.len(), (width * height * 4) as usize);
        let mut raw = Vec::with_capacity((height as usize) * (1 + (width as usize) * 4));
        for y in 0..height as usize {
            raw.push(0); // filter byte = None
            let start = y * (width as usize) * 4;
            raw.extend_from_slice(&rgba[start..start + (width as usize) * 4]);
        }

        // Single stored zlib block (CMF=0x78, FLG=0x01, BFINAL=1, BTYPE=00).
        let mut zlib = Vec::with_capacity(raw.len() + 11);
        zlib.push(0x78);
        zlib.push(0x01);
        zlib.push(0x01);
        let len = raw.len() as u16;
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&(!len).to_le_bytes());
        zlib.extend_from_slice(&raw);
        zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

        let mut png = Vec::new();
        png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.push(8); // bit depth
        ihdr.push(6); // color type RGBA
        ihdr.push(0); // compression
        ihdr.push(0); // filter
        ihdr.push(0); // interlace
        push_png_chunk(&mut png, b"IHDR", &ihdr);
        push_png_chunk(&mut png, b"IDAT", &zlib);
        push_png_chunk(&mut png, b"IEND", &[]);
        png
    }

    #[test]
    fn sniffs_magic_bytes_accurately() {
        assert_eq!(sniff_image_format(b"\x89PNG\r\n\x1a\n\x00"), ImageFormat::Png);
        assert_eq!(sniff_image_format(b"RIFF\x10\x00\x00\x00WEBPVP8 "), ImageFormat::Webp);
        assert_eq!(sniff_image_format(&[0xFF, 0xD8, 0xFF, 0xE0]), ImageFormat::Jpeg);
        assert_eq!(sniff_image_format(b"not an image"), ImageFormat::Unknown);
    }

    #[test]
    fn decodes_real_png_fixture_via_libpng16() {
        let mut pixels = Vec::with_capacity(4 * 4 * 4);
        for y in 0..4u8 {
            for x in 0..4u8 {
                pixels.extend_from_slice(&[x * 60, y * 60, 180, 255]);
            }
        }
        let png_bytes = build_uncompressed_png(4, 4, &pixels);
        let tmp_path = std::env::temp_dir().join(format!(
            "niridesk-stage-test-{}-{}.png",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(&tmp_path, &png_bytes).expect("write fixture png");

        let decoded = decode_image_file(&tmp_path).expect("decode png via libpng16");
        let _ = std::fs::remove_file(&tmp_path);

        assert_eq!(decoded.width, 4);
        assert_eq!(decoded.height, 4);
        assert_eq!(decoded.rgba, pixels);
    }

    #[test]
    fn missing_file_returns_clean_error() {
        let missing = std::env::temp_dir().join("niridesk-stage-definitely-missing-file.png");
        let err = decode_image_file(&missing).expect_err("missing file must fail cleanly");
        assert!(err.contains("failed to open"));
    }

    #[test]
    fn procedural_wallpaper_has_expected_size_and_variance() {
        let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Standard, false);
        let img = generate_procedural_wallpaper_rgba(128, 72, &theme);
        assert_eq!(img.width, 128);
        assert_eq!(img.height, 72);
        assert_eq!(img.rgba.len(), 128 * 72 * 4);

        let first = &img.rgba[0..4];
        let has_variance = img.rgba.as_chunks::<4>().0.iter().any(|px| px.as_slice() != first);
        assert!(has_variance, "procedural wallpaper must contain tonal variance");
        assert!(img.rgba.as_chunks::<4>().0.iter().all(|px| px[3] == 255));
    }

    #[test]
    fn supported_extension_filter_accepts_png_jpeg_webp_only() {
        for ok in ["a.png", "b.JPG", "c.jpeg", "/x/d.WeBp"] {
            assert!(is_supported_static_image_path(Path::new(ok)), "{ok}");
        }
        for no in ["a.svg", "b.gif", "c.avif", "d.jxl", "e.mp4", "noext"] {
            assert!(!is_supported_static_image_path(Path::new(no)), "{no}");
        }
    }

    #[test]
    fn decodes_real_jpeg_fixture_via_libturbojpeg() {
        let lib = DynLib::open("libturbojpeg.so.0").expect("libturbojpeg.so.0 must be installed");
        // SAFETY: Signatures match `/usr/include/turbojpeg.h` on x86_64 Linux.
        let (init_cmp, cmp2, tj_free, destroy): (TjInitFn, TjCompress2Fn, TjFreeFn, TjDestroyFn) =
            unsafe {
                (
                    lib.symbol_fn("tjInitCompress").unwrap(),
                    lib.symbol_fn("tjCompress2").unwrap(),
                    lib.symbol_fn("tjFree").unwrap(),
                    lib.symbol_fn("tjDestroy").unwrap(),
                )
            };

        let src: [u8; 16] = [
            220, 40, 40, 255, // top-left red
            40, 220, 40, 255, // top-right green
            40, 60, 220, 255, // bottom-left blue
            220, 220, 220, 255, // bottom-right white
        ];
        // SAFETY: `tjInitCompress` takes no arguments and returns NULL on failure.
        let handle = unsafe { init_cmp() };
        assert!(!handle.is_null());
        let guard = TjHandleGuard {
            handle,
            destroy_fn: destroy,
        };
        let mut jpeg_ptr: *mut c_uchar = std::ptr::null_mut();
        let mut jpeg_size: c_ulong = 0;
        // SAFETY: `src` is a valid 2x2 tightly packed RGBA8 buffer (pitch=8); output pointers are locals.
        let rc = unsafe {
            cmp2(
                guard.handle,
                src.as_ptr(),
                2,
                8,
                2,
                TJPF_RGBA,
                &mut jpeg_ptr,
                &mut jpeg_size,
                TJSAMP_444,
                98,
                0,
            )
        };
        assert_eq!(rc, 0);
        assert!(!jpeg_ptr.is_null() && jpeg_size > 0);
        // SAFETY: `tjCompress2` allocated `jpeg_size` bytes in `jpeg_ptr` freed by `tjFree`.
        let jpeg_bytes = unsafe { std::slice::from_raw_parts(jpeg_ptr, jpeg_size as usize) }.to_vec();
        // SAFETY: `jpeg_ptr` was allocated by `tjCompress2` and is no longer referenced.
        unsafe { tj_free(jpeg_ptr) };
        drop(guard);

        let tmp_path = std::env::temp_dir().join(format!(
            "niridesk-stage-test-{}-{}.jpg",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(&tmp_path, &jpeg_bytes).expect("write fixture jpeg");

        let decoded = load_static_image_rgba(&tmp_path).expect("decode jpeg via libturbojpeg");
        let _ = std::fs::remove_file(&tmp_path);

        assert_eq!(decoded.width, 2);
        assert_eq!(decoded.height, 2);
        assert_eq!(decoded.rgba.len(), 16);
        for (got, want) in decoded.rgba.as_chunks::<4>().0.iter().zip(src.as_chunks::<4>().0) {
            assert_eq!(got[3], 255, "decoded JPEG alpha must be opaque");
            for ch in 0..3 {
                let diff = got[ch].abs_diff(want[ch]);
                assert!(diff <= 20, "channel {ch} mismatch: got={got:?} want={want:?}");
            }
        }
    }

    #[test]
    fn rejects_oversized_webp_header_before_decoding() {
        // Minimal 30-byte RIFF/WEBP/VP8X container advertising 16384x16384 (256 MP > 64 MP cap).
        let mut webp = Vec::with_capacity(30);
        webp.extend_from_slice(b"RIFF");
        webp.extend_from_slice(&22u32.to_le_bytes());
        webp.extend_from_slice(b"WEBP");
        webp.extend_from_slice(b"VP8X");
        webp.extend_from_slice(&10u32.to_le_bytes());
        webp.extend_from_slice(&[0u8; 4]); // flags
        webp.extend_from_slice(&[0xFF, 0x3F, 0x00]); // canvas width - 1 = 16383
        webp.extend_from_slice(&[0xFF, 0x3F, 0x00]); // canvas height - 1 = 16383
        assert_eq!(webp.len(), 30);

        let tmp_path = std::env::temp_dir().join(format!(
            "niridesk-stage-webp-bomb-{}-{}.webp",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(&tmp_path, &webp).expect("write synthetic oversized webp header");
        let err = decode_image_file(&tmp_path)
            .expect_err("16384x16384 WebP header must be rejected before decoding");
        let _ = std::fs::remove_file(&tmp_path);
        assert!(
            err.contains("exceed safety limit"),
            "unexpected error for oversized WebP header: {err}"
        );
    }

    #[test]
    fn rejects_non_regular_directory_paths_without_blocking() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "niridesk-stage-dir-test-{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&tmp_dir);
        let hdr_err = read_header(&tmp_dir, 16)
            .expect_err("read_header must reject directories");
        let body_err = read_bounded_file(&tmp_dir)
            .expect_err("read_bounded_file must reject directories");
        let _ = std::fs::remove_dir_all(&tmp_dir);
        assert!(hdr_err.contains("non-regular image file"), "unexpected: {hdr_err}");
        assert!(body_err.contains("non-regular image file"), "unexpected: {body_err}");
    }
}
