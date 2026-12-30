//! Minimal headless-safe FFI bindings to `libgdk_pixbuf-2.0`, `libgobject-2.0`, and `libglib-2.0`
//! for decoding PNG/JPEG/WebP/BMP/GIF/SVG static wallpaper images directly into RGBA8 pixels
//! without initializing GTK4 or requiring a display server.

use std::ffi::{c_char, c_int, c_uchar, c_void};

#[repr(C)]
pub struct GdkPixbuf {
    _private: [u8; 0],
}

#[repr(C)]
pub struct GdkPixbufLoader {
    _private: [u8; 0],
}

#[repr(C)]
pub struct GError {
    pub domain: u32,
    pub code: c_int,
    pub message: *mut c_char,
}

// SAFETY: Declarations match `gdk-pixbuf-2.0` and `gobject-2.0` C ABI on x86_64 Linux.
unsafe extern "C" {
    pub fn gdk_pixbuf_loader_new() -> *mut GdkPixbufLoader;
    pub fn gdk_pixbuf_loader_set_size(loader: *mut GdkPixbufLoader, width: c_int, height: c_int);
    pub fn gdk_pixbuf_loader_write(
        loader: *mut GdkPixbufLoader,
        bytes: *const c_uchar,
        count: usize,
        error: *mut *mut GError,
    ) -> c_int;
    pub fn gdk_pixbuf_loader_close(loader: *mut GdkPixbufLoader, error: *mut *mut GError) -> c_int;
    pub fn gdk_pixbuf_loader_get_pixbuf(loader: *mut GdkPixbufLoader) -> *mut GdkPixbuf;
    // Typed use of GCallback and GClosureNotify for size-prepared only.
    #[link_name = "g_signal_connect_data"]
    pub fn connect_size_prepared(
        instance: *mut GdkPixbufLoader,
        signal: *const c_char,
        handler: unsafe extern "C" fn(*mut GdkPixbufLoader, c_int, c_int, *mut c_void),
        data: *mut c_void,
        destroy: Option<unsafe extern "C" fn(*mut c_void, *mut c_void)>,
        flags: c_int,
    ) -> std::ffi::c_ulong;
    pub fn gdk_pixbuf_new_from_file(
        filename: *const c_char,
        error: *mut *mut GError,
    ) -> *mut GdkPixbuf;
    pub fn gdk_pixbuf_get_width(pixbuf: *const GdkPixbuf) -> c_int;
    pub fn gdk_pixbuf_get_height(pixbuf: *const GdkPixbuf) -> c_int;
    pub fn gdk_pixbuf_get_rowstride(pixbuf: *const GdkPixbuf) -> c_int;
    pub fn gdk_pixbuf_get_n_channels(pixbuf: *const GdkPixbuf) -> c_int;
    pub fn gdk_pixbuf_get_has_alpha(pixbuf: *const GdkPixbuf) -> c_int;
    pub fn gdk_pixbuf_get_bits_per_sample(pixbuf: *const GdkPixbuf) -> c_int;
    pub fn gdk_pixbuf_get_pixels(pixbuf: *const GdkPixbuf) -> *const c_uchar;

    pub fn g_object_unref(object: *mut c_void);
    pub fn g_error_free(error: *mut GError);
}
