//! Reference-counted EGL display/context core and owned `wl_egl_window` + `EGLSurface` pairs.
//!
//! # Responsibilities
//! - Owns [`EglCore`] inside `Rc<EglCore>` so every [`StageWindowSurface`] is guaranteed to run
//!   `eglDestroySurface` and `wl_egl_window_destroy` strictly before `eglDestroyContext` and
//!   `eglTerminate`.
//! - Encapsulates `create_window_surface_on` (preferring EGL 1.5 `eglCreatePlatformWindowSurface`
//!   with clean fallback to `eglCreateWindowSurface`) and `resize_window_surface_on`.
//!
//! # Non-Responsibilities
//! - Does NOT select GPUs, resolve `main_device`, or create the shared `EGLContext`.
//! - Does NOT call `eglSwapInterval(1)` or own Wayland layer-shell protocol objects.
//!
//! # Safety & Invariants
//! - Teardown strictly checks `dpy != EGL_NO_DISPLAY`, unbinds any active surface matching the
//!   dropping handle, destroys `EGLSurface` before `wl_egl_window`, and releases the thread after
//!   terminating the display.

use std::cell::Cell;
use std::ffi::c_void;
use std::rc::Rc;

use crate::ffi::egl::{
    EGL_NO_CONTEXT, EGL_NO_DISPLAY, EGL_NO_SURFACE, EGLConfig, EGLContext, EGLDisplay, EGLSurface,
    eglCreatePlatformWindowSurface, eglCreateWindowSurface, eglDestroyContext, eglDestroySurface,
    eglMakeCurrent, eglReleaseThread, eglTerminate, wl_egl_window, wl_egl_window_create,
    wl_egl_window_destroy, wl_egl_window_resize,
};

use super::config::egl_err;

pub(super) struct EglCore {
    pub(super) dpy: EGLDisplay,
    pub(super) ctx: EGLContext,
    pub(super) config: EGLConfig,
    pub(super) active_surface: Cell<EGLSurface>,
}

impl Drop for EglCore {
    fn drop(&mut self) {
        // SAFETY: All `StageWindowSurface` handles hold an `Rc<EglCore>`, so by the time this runs
        // every window surface has already been destroyed. Guard calls against `EGL_NO_DISPLAY`
        // and unbind before destroying the context and terminating the display.
        unsafe {
            if self.dpy != EGL_NO_DISPLAY {
                let _ = eglMakeCurrent(self.dpy, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
                if self.ctx != EGL_NO_CONTEXT {
                    let _ = eglDestroyContext(self.dpy, self.ctx);
                    self.ctx = EGL_NO_CONTEXT;
                }
                let _ = eglTerminate(self.dpy);
                self.dpy = EGL_NO_DISPLAY;
            }
            let _ = eglReleaseThread();
        }
    }
}

/// Owned `wl_egl_window` + `EGLSurface` pair destroyed strictly before [`super::StageEglContext`].
pub struct StageWindowSurface {
    pub(super) core: Rc<EglCore>,
    pub(super) egl_window: *mut wl_egl_window,
    pub(super) egl_surface: EGLSurface,
    pub(super) width: i32,
    pub(super) height: i32,
}

impl StageWindowSurface {
    pub fn width(&self) -> i32 {
        self.width
    }

    pub fn height(&self) -> i32 {
        self.height
    }

    pub fn raw_surface(&self) -> EGLSurface {
        self.egl_surface
    }
}

impl Drop for StageWindowSurface {
    fn drop(&mut self) {
        // SAFETY: `self.egl_surface` and `self.egl_window` were created from `self.core.dpy` and
        // are destroyed once in strict reverse order (EGL surface before `wl_egl_window`).
        unsafe {
            if self.core.dpy != EGL_NO_DISPLAY {
                if self.core.active_surface.get() == self.egl_surface {
                    let _ = eglMakeCurrent(
                        self.core.dpy,
                        EGL_NO_SURFACE,
                        EGL_NO_SURFACE,
                        EGL_NO_CONTEXT,
                    );
                    self.core.active_surface.set(EGL_NO_SURFACE);
                }
                if self.egl_surface != EGL_NO_SURFACE {
                    let _ = eglDestroySurface(self.core.dpy, self.egl_surface);
                    self.egl_surface = EGL_NO_SURFACE;
                }
            }
            if !self.egl_window.is_null() {
                wl_egl_window_destroy(self.egl_window);
                self.egl_window = std::ptr::null_mut();
            }
        }
    }
}

/// Create a transparent-capable RGBA8 `wl_egl_window` surface backed by `wl_surface_ptr`.
///
/// # Safety
/// `wl_surface_ptr` must be a valid `*mut wl_surface` belonging to `core.dpy`'s `wl_display`, and
/// must outlive the returned [`StageWindowSurface`].
pub(super) unsafe fn create_window_surface_on(
    core: &Rc<EglCore>,
    wl_surface_ptr: *mut c_void,
    width: i32,
    height: i32,
) -> Result<StageWindowSurface, String> {
    if wl_surface_ptr.is_null() {
        return Err("wl_surface pointer is null".to_string());
    }
    let w = width.max(1);
    let h = height.max(1);

    // SAFETY: Caller guarantees `wl_surface_ptr` is valid and outlives the returned surface.
    let egl_window = unsafe { wl_egl_window_create(wl_surface_ptr, w, h) };
    if egl_window.is_null() {
        return Err(format!("wl_egl_window_create({w}x{h}) returned null"));
    }

    // Prefer EGL 1.5 `eglCreatePlatformWindowSurface`, falling back cleanly to legacy
    // `eglCreateWindowSurface` if a driver rejects the platform entry point.
    // SAFETY: `core.dpy`, `core.config`, and `egl_window` are valid live pointers.
    let mut egl_surface = unsafe {
        eglCreatePlatformWindowSurface(
            core.dpy,
            core.config,
            egl_window.cast::<c_void>(),
            std::ptr::null(),
        )
    };
    if egl_surface == EGL_NO_SURFACE {
        // SAFETY: `core.dpy`, `core.config`, and `egl_window` remain valid after the failed
        // platform creation attempt, and `attrib_list` is NULL.
        egl_surface = unsafe {
            eglCreateWindowSurface(
                core.dpy,
                core.config,
                egl_window.cast::<c_void>(),
                std::ptr::null(),
            )
        };
    }
    if egl_surface == EGL_NO_SURFACE {
        let err = egl_err();
        // SAFETY: `egl_window` was created above and no EGLSurface references it.
        unsafe { wl_egl_window_destroy(egl_window) };
        return Err(format!("failed to create EGL window surface ({w}x{h}): 0x{err:x}"));
    }

    Ok(StageWindowSurface {
        core: Rc::clone(core),
        egl_window,
        egl_surface,
        width: w,
        height: h,
    })
}

/// Resize an existing [`StageWindowSurface`] in physical buffer pixels (clamped to `>= 1`).
pub(super) fn resize_window_surface_on(surface: &mut StageWindowSurface, width: i32, height: i32) {
    let w = width.max(1);
    let h = height.max(1);
    if surface.width == w && surface.height == h {
        return;
    }
    // SAFETY: `surface.egl_window` is live and non-null for the lifetime of `StageWindowSurface`.
    unsafe {
        wl_egl_window_resize(surface.egl_window, w, h, 0, 0);
    }
    surface.width = w;
    surface.height = h;
}
