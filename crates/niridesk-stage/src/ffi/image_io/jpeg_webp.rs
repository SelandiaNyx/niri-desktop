//! Runtime `dlopen` decoders for JPEG (`libturbojpeg.so.0`) and WebP (`libwebp.so.7`).
//!
//! # Responsibilities
//! - Decodes in-memory JPEG slices to tightly packed top-down `RGBA8` via TurboJPEG with RAII
//!   [`TjHandleGuard`] cleanup and pre-allocation dimension checks against [`MAX_DECODED_PIXELS`].
//! - Decodes in-memory WebP slices via `WebPGetInfo` pre-validation followed by `WebPDecodeRGBA`
//!   and RAII [`WebpBufGuard`] cleanup (`WebPFree`).
//! - Exposes [`decode_jpeg_rgba_via_turbojpeg`] for callers decoding a JPEG path directly.
//!
//! # Non-Responsibilities
//! - Does NOT decode PNG, SVG, GIF, AVIF, or JXL.
//!
//! # Safety & Invariants
//! - TurboJPEG constants (`TJPF_RGBA = 7`, `TJFLAG_FASTDCT = 2048`, `TJSAMP_444 = 0`) and function
//!   signatures verified against `/usr/include/turbojpeg.h`.
//! - WebP signatures verified against `/usr/include/webp/decode.h` and `/usr/include/webp/types.h`.

use std::ffi::{CStr, c_char, c_int, c_uchar, c_ulong, c_void};
use std::path::Path;

use super::super::DynLib;
use super::{DecodedRgbaImage, MAX_DECODED_PIXELS, read_bounded_file};

// Verified directly against `/usr/include/turbojpeg.h`.
pub(super) const TJPF_RGBA: c_int = 7;
const TJFLAG_FASTDCT: c_int = 2048;
#[cfg(test)]
pub(super) const TJSAMP_444: c_int = 0;

pub(super) struct TjHandleGuard {
    pub(super) handle: *mut c_void,
    pub(super) destroy_fn: unsafe extern "C" fn(*mut c_void) -> c_int,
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
        // SAFETY: `ptr` is non-null and NUL-terminated until the next TurboJPEG call.
        unsafe { CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned()
    }
}

pub(super) type TjInitFn = unsafe extern "C" fn() -> *mut c_void;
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
pub(super) type TjDestroyFn = unsafe extern "C" fn(*mut c_void) -> c_int;
type TjGetErrorStr2Fn = unsafe extern "C" fn(*mut c_void) -> *mut c_char;
#[cfg(test)]
pub(super) type TjCompress2Fn = unsafe extern "C" fn(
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
pub(super) type TjFreeFn = unsafe extern "C" fn(*mut c_uchar);

/// Decode a JPEG file to tightly packed top-down `RGBA8` pixels via runtime `dlopen("libturbojpeg.so.0")`.
pub fn decode_jpeg_rgba_via_turbojpeg(path: &Path) -> Result<DecodedRgbaImage, String> {
    let data = read_bounded_file(path)?;
    decode_jpeg_bytes(&data, path)
}

pub(super) fn decode_jpeg_bytes(data: &[u8], path: &Path) -> Result<DecodedRgbaImage, String> {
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

pub(super) fn decode_webp_bytes(data: &[u8], path: &Path) -> Result<DecodedRgbaImage, String> {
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
        return Err(format!(
            "libwebp WebPDecodeRGBA failed for '{}'",
            path.display()
        ));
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
