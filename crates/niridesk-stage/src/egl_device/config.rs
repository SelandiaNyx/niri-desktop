//! EGL config selection, GLES 3.2/3.0 context creation, and low-level error/teardown helpers.
//!
//! # Responsibilities
//! - Chooses an RGBA8 OpenGL ES 3 window `EGLConfig` (strict zero-depth/stencil first, relaxed
//!   fallback second).
//! - Creates the single shared OpenGL ES 3.2 `EGLContext` with clean 3.0 fallback.
//! - Provides [`terminate_display_if_valid`] and [`egl_err`] for safe cleanup and diagnostics.
//!
//! # Non-Responsibilities
//! - Does NOT create Wayland surfaces, query `main_device`, or call `eglSwapInterval(1)`.
//!
//! # Safety & Invariants
//! - Every `unsafe` block carries an explicit `// SAFETY:` justification.
//! - All attribute arrays are `EGL_NONE`-terminated and loops are strictly bounded.

use crate::ffi::egl::{
    EGL_ALPHA_SIZE, EGL_BLUE_SIZE, EGL_CONTEXT_MAJOR_VERSION, EGL_CONTEXT_MINOR_VERSION,
    EGL_DEPTH_SIZE, EGL_GREEN_SIZE, EGL_NO_CONTEXT, EGL_NO_DISPLAY, EGL_NONE, EGL_OPENGL_ES3_BIT,
    EGL_RED_SIZE, EGL_RENDERABLE_TYPE, EGL_STENCIL_SIZE, EGL_SURFACE_TYPE, EGL_TRUE,
    EGL_WINDOW_BIT, EGLConfig, EGLContext, EGLDisplay, EGLint, eglChooseConfig, eglCreateContext,
    eglGetError, eglTerminate,
};

/// Select an RGBA8 OpenGL ES 3 window config, preferring zero depth/stencil buffers.
pub(super) fn choose_rgba8_es3_config(dpy: EGLDisplay) -> Result<EGLConfig, String> {
    let strict_attrs = [
        EGL_SURFACE_TYPE,
        EGL_WINDOW_BIT,
        EGL_RENDERABLE_TYPE,
        EGL_OPENGL_ES3_BIT,
        EGL_RED_SIZE,
        8,
        EGL_GREEN_SIZE,
        8,
        EGL_BLUE_SIZE,
        8,
        EGL_ALPHA_SIZE,
        8,
        EGL_DEPTH_SIZE,
        0,
        EGL_STENCIL_SIZE,
        0,
        EGL_NONE,
    ];
    let relaxed_attrs = [
        EGL_SURFACE_TYPE,
        EGL_WINDOW_BIT,
        EGL_RENDERABLE_TYPE,
        EGL_OPENGL_ES3_BIT,
        EGL_RED_SIZE,
        8,
        EGL_GREEN_SIZE,
        8,
        EGL_BLUE_SIZE,
        8,
        EGL_ALPHA_SIZE,
        8,
        EGL_NONE,
    ];

    for attrs in [&strict_attrs[..], &relaxed_attrs[..]] {
        let mut config: EGLConfig = std::ptr::null_mut();
        let mut num_config: EGLint = 0;
        // SAFETY: `dpy` is initialized, `attrs` ends in `EGL_NONE`, and output pointers are valid.
        let ok = unsafe { eglChooseConfig(dpy, attrs.as_ptr(), &mut config, 1, &mut num_config) };
        if ok == EGL_TRUE && num_config >= 1 && !config.is_null() {
            return Ok(config);
        }
    }

    Err(format!(
        "eglChooseConfig found no RGBA8 OpenGL ES 3 window config: 0x{:x}",
        egl_err()
    ))
}

/// Create one shared OpenGL ES 3.2 context (falling back cleanly to ES 3.0).
pub(super) fn create_shared_gles_context(
    dpy: EGLDisplay,
    config: EGLConfig,
) -> Result<(EGLContext, i32, i32), String> {
    for (major, minor) in [(3, 2), (3, 0)] {
        let ctx_attrs = [
            EGL_CONTEXT_MAJOR_VERSION,
            major,
            EGL_CONTEXT_MINOR_VERSION,
            minor,
            EGL_NONE,
        ];
        // SAFETY: `dpy` and `config` are valid and `ctx_attrs` is terminated with `EGL_NONE`.
        let ctx = unsafe { eglCreateContext(dpy, config, EGL_NO_CONTEXT, ctx_attrs.as_ptr()) };
        if ctx != EGL_NO_CONTEXT {
            return Ok((ctx, major, minor));
        }
    }
    Err(format!(
        "eglCreateContext failed for both GLES 3.2 and 3.0: 0x{:x}",
        egl_err()
    ))
}

/// Terminate an unowned `EGLDisplay` created during failed initialization.
pub(super) fn terminate_display_if_valid(dpy: EGLDisplay) {
    if dpy != EGL_NO_DISPLAY {
        // SAFETY: Caller only invokes this on error paths after `eglGetPlatformDisplay` returned
        // a valid non-null display and before any live `StageEglContext` assumes ownership.
        unsafe {
            let _ = eglTerminate(dpy);
        }
    }
}

/// Return the thread-local EGL error code.
pub(super) fn egl_err() -> EGLint {
    // SAFETY: `eglGetError` is always safe to call to fetch the thread-local EGL error code.
    unsafe { eglGetError() }
}
