//! Runtime `dlopen("libpng16.so.16")` simplified in-memory PNG decoder for `niridesk-stage`.
//!
//! # Responsibilities
//! - Declares the ABI-verified `#[repr(C)] PngImage` struct (`size_of == 104` on x86_64 Linux)
//!   and compile-time offset assertions matching `/usr/include/libpng16/png.h`.
//! - Wraps `PngImage` in RAII [`PngImageGuard`] so `png_image_free` runs unconditionally on every
//!   early return, dimension rejection, or decode failure.
//! - Decodes strictly from a bounded in-memory byte slice via `png_image_begin_read_from_memory`
//!   (eliminating the path-reopen TOCTOU race).
//!
//! # Non-Responsibilities
//! - Does NOT open files directly or fall back to `gdk-pixbuf` / `libglycin`.
//!
//! # Safety & Invariants
//! - Function signatures verified against `/usr/include/libpng16/png.h:3238-3282`.
//! - `png_image_free` is documented safe to call at any time after `PngImage` initialization and
//!   sets `image->opaque` to `NULL`, making double-free impossible.

use std::ffi::{CStr, c_char, c_int, c_void};
use std::path::Path;

use super::super::DynLib;
use super::{DecodedRgbaImage, MAX_DECODED_PIXELS};

const PNG_IMAGE_VERSION: u32 = 1;
const PNG_FORMAT_RGBA: u32 = 3;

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
        let mut copy = self.message;
        copy[63] = 0;
        // SAFETY: `self.message` is a fixed 64-byte buffer populated by libpng and forced
        // NUL-terminated at index 63 above before calling `CStr::from_ptr`.
        unsafe { CStr::from_ptr(copy.as_ptr()) }
            .to_string_lossy()
            .into_owned()
    }
}

/// RAII guard guaranteeing `png_image_free` releases libpng's opaque state on every exit path.
struct PngImageGuard {
    img: PngImage,
    free_fn: unsafe extern "C" fn(*mut PngImage),
}

impl Drop for PngImageGuard {
    fn drop(&mut self) {
        // SAFETY: `self.img` was zero-initialized with `version = PNG_IMAGE_VERSION` and
        // `opaque = NULL`; `/usr/include/libpng16/png.h` guarantees `png_image_free` may be
        // called at any time after initialization and clears `opaque` to NULL.
        unsafe { (self.free_fn)(&mut self.img) };
    }
}

pub(super) fn decode_png_bytes(data: &[u8], path: &Path) -> Result<DecodedRgbaImage, String> {
    if data.is_empty() {
        return Err(format!("empty PNG data for '{}'", path.display()));
    }
    let lib = DynLib::open("libpng16.so.16")?;
    // SAFETY: Function signatures match `/usr/include/libpng16/png.h:3238-3282` on x86_64 Linux.
    let (begin_read_mem, finish_read, free_img): (
        unsafe extern "C" fn(*mut PngImage, *const c_void, usize) -> c_int,
        unsafe extern "C" fn(*mut PngImage, *const c_void, *mut c_void, i32, *mut c_void) -> c_int,
        unsafe extern "C" fn(*mut PngImage),
    ) = unsafe {
        (
            lib.symbol_fn("png_image_begin_read_from_memory")?,
            lib.symbol_fn("png_image_finish_read")?,
            lib.symbol_fn("png_image_free")?,
        )
    };

    let mut guard = PngImageGuard {
        img: PngImage::zeroed_v1(),
        free_fn: free_img,
    };

    // SAFETY: `guard.img` is initialized with `version = PNG_IMAGE_VERSION` and `opaque = NULL`;
    // `data` is readable for `data.len()` bytes and lives across both begin/finish calls.
    let ok = unsafe { begin_read_mem(&mut guard.img, data.as_ptr().cast::<c_void>(), data.len()) };
    if ok == 0 {
        let msg = guard.img.message_string();
        return Err(format!(
            "libpng begin_read failed for '{}': {msg}",
            path.display()
        ));
    }

    let w = guard.img.width as usize;
    let h = guard.img.height as usize;
    let pixels = w
        .checked_mul(h)
        .ok_or_else(|| "PNG dimensions overflow usize".to_string())?;
    if pixels == 0 || pixels > MAX_DECODED_PIXELS {
        return Err(format!(
            "PNG dimensions {}x{} exceed safety limit ({MAX_DECODED_PIXELS} pixels)",
            guard.img.width, guard.img.height
        ));
    }

    let byte_len = pixels
        .checked_mul(4)
        .ok_or_else(|| "PNG RGBA buffer size overflow".to_string())?;
    let row_bytes = w
        .checked_mul(4)
        .ok_or_else(|| "PNG row stride overflow usize".to_string())?;
    let row_stride = i32::try_from(row_bytes)
        .map_err(|_| "PNG row stride overflow i32".to_string())?;
    guard.img.format = PNG_FORMAT_RGBA;
    let mut rgba = vec![0u8; byte_len];

    // SAFETY: `rgba` holds exact `width * height * 4` bytes and `row_stride` matches tightly
    // packed top-down RGBA8 layout. `PngImageGuard` safely cleans up `guard.img.opaque` on drop.
    let finish_ok = unsafe {
        finish_read(
            &mut guard.img,
            std::ptr::null(),
            rgba.as_mut_ptr().cast::<c_void>(),
            row_stride,
            std::ptr::null_mut(),
        )
    };
    if finish_ok == 0 || (guard.img.warning_or_error & 0x03) > 1 {
        let msg = guard.img.message_string();
        return Err(format!(
            "libpng finish_read failed for '{}': {msg}",
            path.display()
        ));
    }

    Ok(DecodedRgbaImage {
        width: guard.img.width,
        height: guard.img.height,
        rgba,
    })
}
