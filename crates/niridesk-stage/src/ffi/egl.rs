//! Zero-`bindgen` FFI bindings for `libEGL` (1.5), `libwayland-egl`, and optional `libgbm.so.1`.
//!
//! # Responsibilities
//! - Declares EGL 1.5 constants, types, and entry points linked against `libEGL` and
//!   `libwayland-egl`.
//! - Loads `EGL_EXT_device_query` extension functions (`eglQueryDisplayAttribEXT`,
//!   `eglQueryDeviceStringEXT`) via `eglGetProcAddress` for dynamic `main_device` render-node
//!   verification (`AGENTS.md` Rule 1 — zero hardcoded GPU PCI IDs).
//! - Provides [`enforce_swap_interval_zero`] to lock `eglSwapInterval(dpy, 0)` (Constraint #4).
//! - Optionally loads `libgbm.so.1` via [`GbmLib`] for headless DMA-BUF allocation/export.
//!
//! # Non-Responsibilities
//! - Does NOT create Wayland surfaces, select outputs, or own rendering loops.
//!
//! # Safety & Invariants
//! - Never calls `eglSwapInterval(1)`.
//! - Every `unsafe` block includes a `// SAFETY:` justification.

// C ABI EGL 1.5 / GBM type and constant names mirror system headers; unused entries stay for completeness.
#![allow(non_camel_case_types, dead_code)]

use std::ffi::{CStr, c_char, c_int, c_uint, c_void};

use super::DynLib;

pub type EGLBoolean = c_uint;
pub type EGLint = i32;
pub type EGLenum = c_uint;
pub type EGLAttrib = isize;
pub type EGLDisplay = *mut c_void;
pub type EGLConfig = *mut c_void;
pub type EGLSurface = *mut c_void;
pub type EGLContext = *mut c_void;
pub type EGLDeviceEXT = *mut c_void;
pub type EGLNativeDisplayType = *mut c_void;
pub type EGLNativeWindowType = *mut c_void;
pub type EglProc = unsafe extern "C" fn();

pub const EGL_FALSE: EGLBoolean = 0;
pub const EGL_TRUE: EGLBoolean = 1;

pub const EGL_NO_DISPLAY: EGLDisplay = std::ptr::null_mut();
pub const EGL_NO_SURFACE: EGLSurface = std::ptr::null_mut();
pub const EGL_NO_CONTEXT: EGLContext = std::ptr::null_mut();
pub const EGL_NO_DEVICE_EXT: EGLDeviceEXT = std::ptr::null_mut();

pub const EGL_SUCCESS: EGLint = 0x3000;
pub const EGL_ALPHA_SIZE: EGLint = 0x3021;
pub const EGL_BLUE_SIZE: EGLint = 0x3022;
pub const EGL_GREEN_SIZE: EGLint = 0x3023;
pub const EGL_RED_SIZE: EGLint = 0x3024;
pub const EGL_DEPTH_SIZE: EGLint = 0x3025;
pub const EGL_STENCIL_SIZE: EGLint = 0x3026;
pub const EGL_SURFACE_TYPE: EGLint = 0x3033;
pub const EGL_NONE: EGLint = 0x3038;
pub const EGL_RENDERABLE_TYPE: EGLint = 0x3040;
pub const EGL_VENDOR: EGLint = 0x3053;
pub const EGL_VERSION: EGLint = 0x3054;
pub const EGL_EXTENSIONS: EGLint = 0x3055;

pub const EGL_PBUFFER_BIT: EGLint = 0x0001;
pub const EGL_WINDOW_BIT: EGLint = 0x0004;
pub const EGL_OPENGL_ES2_BIT: EGLint = 0x0004;
pub const EGL_OPENGL_ES3_BIT: EGLint = 0x0040;
pub const EGL_OPENGL_ES_API: EGLenum = 0x30A0;

pub const EGL_CONTEXT_MAJOR_VERSION: EGLint = 0x3098;
pub const EGL_CONTEXT_MINOR_VERSION: EGLint = 0x30FB;

/// `EGL_PLATFORM_GBM_KHR` (`0x31D7`).
pub const EGL_PLATFORM_GBM_KHR: EGLenum = 0x31D7;
/// `EGL_PLATFORM_WAYLAND_KHR` (`0x31D8`).
pub const EGL_PLATFORM_WAYLAND_KHR: EGLenum = 0x31D8;

/// `EGL_DEVICE_EXT` (`0x322C`) for `eglQueryDisplayAttribEXT`.
pub const EGL_DEVICE_EXT: EGLint = 0x322C;
/// `EGL_DRM_RENDER_NODE_FILE_EXT` (`0x3377`) for `eglQueryDeviceStringEXT`.
pub const EGL_DRM_RENDER_NODE_FILE_EXT: EGLint = 0x3377;

/// Opaque `wl_egl_window` from `libwayland-egl`.
#[repr(C)]
pub struct wl_egl_window {
    _private: [u8; 0],
}

/// Opaque `gbm_device` from `libgbm.so.1`.
#[repr(C)]
pub struct gbm_device {
    _private: [u8; 0],
}

/// Opaque `gbm_bo` from `libgbm.so.1`.
#[repr(C)]
pub struct gbm_bo {
    _private: [u8; 0],
}

pub const fn gbm_fourcc(a: u8, b: u8, c: u8, d: u8) -> u32 {
    (a as u32) | ((b as u32) << 8) | ((c as u32) << 16) | ((d as u32) << 24)
}

pub const GBM_FORMAT_XRGB8888: u32 = gbm_fourcc(b'X', b'R', b'2', b'4');
pub const GBM_FORMAT_ARGB8888: u32 = gbm_fourcc(b'A', b'R', b'2', b'4');

pub const GBM_BO_USE_SCANOUT: u32 = 1 << 0;
pub const GBM_BO_USE_RENDERING: u32 = 1 << 2;
pub const GBM_BO_USE_LINEAR: u32 = 1 << 4;

pub type PfnEglQueryDisplayAttribEXT =
    unsafe extern "C" fn(dpy: EGLDisplay, attribute: EGLint, value: *mut EGLAttrib) -> EGLBoolean;
pub type PfnEglQueryDeviceStringEXT =
    unsafe extern "C" fn(device: EGLDeviceEXT, name: EGLint) -> *const c_char;

// SAFETY: Declarations match Khronos `EGL/egl.h` and `wayland-egl.h` ABI on x86_64 Linux.
unsafe extern "C" {
    pub fn eglGetPlatformDisplay(
        platform: EGLenum,
        native_display: *mut c_void,
        attrib_list: *const EGLAttrib,
    ) -> EGLDisplay;
    pub fn eglGetDisplay(display_id: EGLNativeDisplayType) -> EGLDisplay;
    pub fn eglInitialize(dpy: EGLDisplay, major: *mut EGLint, minor: *mut EGLint) -> EGLBoolean;
    pub fn eglTerminate(dpy: EGLDisplay) -> EGLBoolean;
    pub fn eglBindAPI(api: EGLenum) -> EGLBoolean;
    pub fn eglChooseConfig(
        dpy: EGLDisplay,
        attrib_list: *const EGLint,
        configs: *mut EGLConfig,
        config_size: EGLint,
        num_config: *mut EGLint,
    ) -> EGLBoolean;
    pub fn eglCreateContext(
        dpy: EGLDisplay,
        config: EGLConfig,
        share_context: EGLContext,
        attrib_list: *const EGLint,
    ) -> EGLContext;
    pub fn eglDestroyContext(dpy: EGLDisplay, ctx: EGLContext) -> EGLBoolean;
    pub fn eglCreatePlatformWindowSurface(
        dpy: EGLDisplay,
        config: EGLConfig,
        native_window: *mut c_void,
        attrib_list: *const EGLAttrib,
    ) -> EGLSurface;
    pub fn eglCreateWindowSurface(
        dpy: EGLDisplay,
        config: EGLConfig,
        win: EGLNativeWindowType,
        attrib_list: *const EGLint,
    ) -> EGLSurface;
    pub fn eglCreatePbufferSurface(
        dpy: EGLDisplay,
        config: EGLConfig,
        attrib_list: *const EGLint,
    ) -> EGLSurface;
    pub fn eglDestroySurface(dpy: EGLDisplay, surface: EGLSurface) -> EGLBoolean;
    pub fn eglMakeCurrent(
        dpy: EGLDisplay,
        draw: EGLSurface,
        read: EGLSurface,
        ctx: EGLContext,
    ) -> EGLBoolean;
    pub fn eglSwapBuffers(dpy: EGLDisplay, surface: EGLSurface) -> EGLBoolean;
    pub fn eglSwapInterval(dpy: EGLDisplay, interval: EGLint) -> EGLBoolean;
    pub fn eglGetProcAddress(procname: *const c_char) -> Option<EglProc>;
    pub fn eglGetError() -> EGLint;
    pub fn eglQueryString(dpy: EGLDisplay, name: EGLint) -> *const c_char;
    pub fn eglGetCurrentContext() -> EGLContext;
    pub fn eglReleaseThread() -> EGLBoolean;

    // `libwayland-egl`
    pub fn wl_egl_window_create(
        surface: *mut c_void,
        width: c_int,
        height: c_int,
    ) -> *mut wl_egl_window;
    pub fn wl_egl_window_destroy(egl_window: *mut wl_egl_window);
    pub fn wl_egl_window_resize(
        egl_window: *mut wl_egl_window,
        width: c_int,
        height: c_int,
        dx: c_int,
        dy: c_int,
    );
    pub fn wl_egl_window_get_attached_size(
        egl_window: *mut wl_egl_window,
        width: *mut c_int,
        height: *mut c_int,
    );
}

/// Enforce `eglSwapInterval(dpy, 0)` (locked Constraint #4).
///
/// Presentation pacing is driven strictly by per-surface `wl_surface::frame` callbacks so
/// multi-surface or high-refresh Wayland outputs never stall inside `eglSwapBuffers`.
///
/// # Safety
/// `dpy` must be an initialized `EGLDisplay` with a current context/surface on this thread.
pub unsafe fn enforce_swap_interval_zero(dpy: EGLDisplay) -> Result<(), EGLint> {
    // SAFETY: Caller guarantees `dpy` is initialized and bound on the calling thread.
    let ok = unsafe { eglSwapInterval(dpy, 0) };
    if ok == EGL_TRUE {
        Ok(())
    } else {
        // SAFETY: `eglGetError` is always safe to call to retrieve the thread-local EGL error.
        Err(unsafe { eglGetError() })
    }
}

/// Dynamically resolved `EGL_EXT_device_query` entry points.
#[derive(Debug, Clone, Copy)]
pub struct EglDeviceQueryProcs {
    pub query_display_attrib_ext: PfnEglQueryDisplayAttribEXT,
    pub query_device_string_ext: PfnEglQueryDeviceStringEXT,
}

impl EglDeviceQueryProcs {
    /// Load `eglQueryDisplayAttribEXT` and `eglQueryDeviceStringEXT` via `eglGetProcAddress`.
    pub fn load() -> Result<Self, String> {
        let p_attrib = load_egl_proc(c"eglQueryDisplayAttribEXT")?;
        let p_str = load_egl_proc(c"eglQueryDeviceStringEXT")?;
        // SAFETY: `eglGetProcAddress` returned non-null addresses for the exact named
        // `EGL_EXT_device_query` entry points verified against `/usr/include/EGL/eglext.h`.
        let query_display_attrib_ext: PfnEglQueryDisplayAttribEXT =
            unsafe { std::mem::transmute::<EglProc, PfnEglQueryDisplayAttribEXT>(p_attrib) };
        // SAFETY: Same as above for `eglQueryDeviceStringEXT`.
        let query_device_string_ext: PfnEglQueryDeviceStringEXT =
            unsafe { std::mem::transmute::<EglProc, PfnEglQueryDeviceStringEXT>(p_str) };
        Ok(Self {
            query_display_attrib_ext,
            query_device_string_ext,
        })
    }

    /// Query the DRM render-node path (e.g. `/dev/dri/renderD128`) backing `dpy`.
    ///
    /// # Safety
    /// `dpy` must be a valid initialized `EGLDisplay`.
    pub unsafe fn render_node_path(&self, dpy: EGLDisplay) -> Option<String> {
        let mut dev_attrib: EGLAttrib = 0;
        // SAFETY: `dpy` is initialized per caller contract and `dev_attrib` is writable.
        let ok = unsafe { (self.query_display_attrib_ext)(dpy, EGL_DEVICE_EXT, &mut dev_attrib) };
        if ok != EGL_TRUE || dev_attrib == 0 {
            return None;
        }
        let dev = dev_attrib as EGLDeviceEXT;
        // SAFETY: `dev` came directly from `eglQueryDisplayAttribEXT(EGL_DEVICE_EXT)`.
        let path_ptr = unsafe { (self.query_device_string_ext)(dev, EGL_DRM_RENDER_NODE_FILE_EXT) };
        // SAFETY: `eglQueryDeviceStringEXT` returns either NULL or a static NUL-terminated string.
        unsafe { super::cstr_to_string_opt(path_ptr) }
    }
}

fn load_egl_proc(name: &CStr) -> Result<EglProc, String> {
    // SAFETY: `name` is a valid NUL-terminated C string literal.
    unsafe { eglGetProcAddress(name.as_ptr()) }
        .ok_or_else(|| format!("eglGetProcAddress('{}') returned null", name.to_string_lossy()))
}

/// Optional runtime `libgbm.so.1` loader for headless DMA-BUF buffer objects.
pub struct GbmLib {
    _lib: DynLib,
    pub create_device: unsafe extern "C" fn(fd: c_int) -> *mut gbm_device,
    pub device_destroy: unsafe extern "C" fn(gbm: *mut gbm_device),
    pub bo_create: unsafe extern "C" fn(
        gbm: *mut gbm_device,
        width: u32,
        height: u32,
        format: u32,
        flags: u32,
    ) -> *mut gbm_bo,
    pub bo_destroy: unsafe extern "C" fn(bo: *mut gbm_bo),
    pub bo_get_fd: unsafe extern "C" fn(bo: *mut gbm_bo) -> c_int,
    pub bo_get_stride: unsafe extern "C" fn(bo: *mut gbm_bo) -> u32,
    pub bo_get_modifier: unsafe extern "C" fn(bo: *mut gbm_bo) -> u64,
}

impl GbmLib {
    /// Dynamically load `libgbm.so.1` and resolve the required GBM device/BO entry points.
    pub fn load() -> Result<Self, String> {
        let lib = DynLib::open("libgbm.so.1")?;
        // SAFETY: Signatures match `/usr/include/gbm.h` on x86_64 Linux, and `_lib` stays alive
        // for the full lifetime of `Self`.
        unsafe {
            let create_device = lib.symbol_fn("gbm_create_device")?;
            let device_destroy = lib.symbol_fn("gbm_device_destroy")?;
            let bo_create = lib.symbol_fn("gbm_bo_create")?;
            let bo_destroy = lib.symbol_fn("gbm_bo_destroy")?;
            let bo_get_fd = lib.symbol_fn("gbm_bo_get_fd")?;
            let bo_get_stride = lib.symbol_fn("gbm_bo_get_stride")?;
            let bo_get_modifier = lib.symbol_fn("gbm_bo_get_modifier")?;
            Ok(Self {
                _lib: lib,
                create_device,
                device_destroy,
                bo_create,
                bo_destroy,
                bo_get_fd,
                bo_get_stride,
                bo_get_modifier,
            })
        }
    }
}
