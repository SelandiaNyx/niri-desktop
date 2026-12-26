//! `EGL 1.5` Wayland display/context setup (`EglState`), `make_current`, and `Drop` teardown.

use std::ffi::{CStr, c_void};
use std::ptr;

use super::gl_programs::{RenderError, SharedGlPrograms, egl_err};
use crate::ffi::egl::{self, EGLConfig, EGLContext, EGLDisplay, EGLSurface, EGLint};
use crate::ffi::gles;

/// Shared EGL 1.5 display & GLES 3.2 context bound to a Wayland `wl_display`.
pub struct EglState {
    pub(super) display: EGLDisplay,
    pub(super) config: EGLConfig,
    pub(super) context: EGLContext,
    pub(super) wl_display_ptr: *mut c_void,
    pub(super) gles_dl_handle: *mut c_void,
    pub(super) programs: Option<SharedGlPrograms>,
    pub(super) egl_major: i32,
    pub(super) egl_minor: i32,
}

impl EglState {
    /// Initialize EGL 1.5 on `wl_display_ptr` and create a GLES 3.2 context (graceful fallback to 3.0).
    ///
    /// # Safety
    /// `wl_display_ptr` must be a valid `*mut wl_display` that outlives this `EglState`.
    pub unsafe fn new_wayland(wl_display_ptr: *mut c_void) -> Result<Self, RenderError> {
        // SAFETY: Opening libGLESv2 lazily as fallback lookup handle for `mpv_opengl_init_params`.
        let gles_dl_handle = unsafe {
            let h = libc::dlopen(c"libGLESv2.so.2".as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL);
            if h.is_null() {
                libc::dlopen(c"libGLESv2.so".as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL)
            } else {
                h
            }
        };
        struct DlHandleGuard(*mut c_void);
        impl DlHandleGuard {
            fn as_ptr(&self) -> *mut c_void {
                self.0
            }
            fn into_raw(mut self) -> *mut c_void {
                let h = self.0;
                self.0 = ptr::null_mut();
                h
            }
        }
        impl Drop for DlHandleGuard {
            fn drop(&mut self) {
                if !self.0.is_null() {
                    // SAFETY: `self.0` is an owned handle returned by `libc::dlopen` above.
                    unsafe {
                        let _ = libc::dlclose(self.0);
                    }
                    self.0 = ptr::null_mut();
                }
            }
        }
        let gles_dl_guard = DlHandleGuard(gles_dl_handle);

        // SAFETY: `wl_display_ptr` is valid per caller contract.
        let mut display = unsafe {
            egl::eglGetPlatformDisplay(egl::EGL_PLATFORM_WAYLAND_KHR, wl_display_ptr, ptr::null())
        };
        if display == egl::EGL_NO_DISPLAY {
            // SAFETY: Fallback to legacy `eglGetDisplay`.
            display = unsafe { egl::eglGetDisplay(wl_display_ptr) };
        }
        if display == egl::EGL_NO_DISPLAY {
            return Err(egl_err("eglGetPlatformDisplay"));
        }

        let mut egl_major: EGLint = 0;
        let mut egl_minor: EGLint = 0;
        // SAFETY: `display` is valid.
        if unsafe { egl::eglInitialize(display, &mut egl_major, &mut egl_minor) } == egl::EGL_FALSE
        {
            return Err(egl_err("eglInitialize"));
        }

        // SAFETY: Select OpenGL ES client API.
        if unsafe { egl::eglBindAPI(egl::EGL_OPENGL_ES_API) } == egl::EGL_FALSE {
            // SAFETY: `display` was initialized by `eglInitialize` above and is not current.
            unsafe { egl::eglTerminate(display) };
            return Err(egl_err("eglBindAPI"));
        }

        let es3_attribs: [EGLint; 15] = [
            egl::EGL_SURFACE_TYPE,
            egl::EGL_WINDOW_BIT,
            egl::EGL_RENDERABLE_TYPE,
            egl::EGL_OPENGL_ES3_BIT,
            egl::EGL_RED_SIZE,
            8,
            egl::EGL_GREEN_SIZE,
            8,
            egl::EGL_BLUE_SIZE,
            8,
            egl::EGL_ALPHA_SIZE,
            8,
            egl::EGL_DEPTH_SIZE,
            0,
            egl::EGL_NONE,
        ];
        let es2_attribs: [EGLint; 15] = [
            egl::EGL_SURFACE_TYPE,
            egl::EGL_WINDOW_BIT,
            egl::EGL_RENDERABLE_TYPE,
            egl::EGL_OPENGL_ES2_BIT,
            egl::EGL_RED_SIZE,
            8,
            egl::EGL_GREEN_SIZE,
            8,
            egl::EGL_BLUE_SIZE,
            8,
            egl::EGL_ALPHA_SIZE,
            8,
            egl::EGL_DEPTH_SIZE,
            0,
            egl::EGL_NONE,
        ];

        let mut config: EGLConfig = ptr::null_mut();
        let mut num_config: EGLint = 0;
        // SAFETY: Choosing RGBA8 window-renderable EGLConfig.
        let chosen = unsafe {
            let ok3 = egl::eglChooseConfig(
                display,
                es3_attribs.as_ptr(),
                &mut config,
                1,
                &mut num_config,
            );
            if ok3 == egl::EGL_TRUE && num_config > 0 {
                true
            } else {
                egl::eglChooseConfig(
                    display,
                    es2_attribs.as_ptr(),
                    &mut config,
                    1,
                    &mut num_config,
                ) == egl::EGL_TRUE
                    && num_config > 0
            }
        };
        if !chosen || config.is_null() {
            // SAFETY: `display` was initialized by `eglInitialize` above and is not current.
            unsafe { egl::eglTerminate(display) };
            return Err(egl_err("eglChooseConfig"));
        }

        // Prefer OpenGL ES 3.2 (Intel Arc B580 / Mesa), gracefully falling back to ES 3.0.
        let ctx_32: [EGLint; 5] = [
            egl::EGL_CONTEXT_MAJOR_VERSION,
            3,
            egl::EGL_CONTEXT_MINOR_VERSION,
            2,
            egl::EGL_NONE,
        ];
        let ctx_30: [EGLint; 5] = [
            egl::EGL_CONTEXT_MAJOR_VERSION,
            3,
            egl::EGL_CONTEXT_MINOR_VERSION,
            0,
            egl::EGL_NONE,
        ];

        // SAFETY: Valid `display` and `config`.
        let mut context = unsafe {
            egl::eglCreateContext(display, config, egl::EGL_NO_CONTEXT, ctx_32.as_ptr())
        };
        if context == egl::EGL_NO_CONTEXT {
            // SAFETY: Valid `display` and `config`.
            context = unsafe {
                egl::eglCreateContext(display, config, egl::EGL_NO_CONTEXT, ctx_30.as_ptr())
            };
        }
        if context == egl::EGL_NO_CONTEXT {
            // SAFETY: `display` was initialized by `eglInitialize` above and is not current.
            unsafe { egl::eglTerminate(display) };
            return Err(egl_err("eglCreateContext"));
        }

        tracing::info!("EGL {egl_major}.{egl_minor} + GLES 3.x context initialized on Wayland");
        let _ = gles_dl_guard.as_ptr();

        Ok(Self {
            display,
            config,
            context,
            wl_display_ptr,
            gles_dl_handle: gles_dl_guard.into_raw(),
            programs: None,
            egl_major,
            egl_minor,
        })
    }

    pub fn version(&self) -> (i32, i32) {
        (self.egl_major, self.egl_minor)
    }

    pub fn wl_display_ptr(&self) -> *mut c_void {
        self.wl_display_ptr
    }

    pub fn gles_dl_handle(&self) -> *mut c_void {
        self.gles_dl_handle
    }

    /// Make `surface` current with our shared EGLContext and lazily compile GLES shaders.
    ///
    /// # Safety
    /// `surface` must be a valid `EGLSurface` belonging to `self.display`.
    pub unsafe fn make_current(&mut self, surface: EGLSurface) -> Result<(), RenderError> {
        // SAFETY: `self.display`, `surface`, and `self.context` are valid handles.
        if unsafe { egl::eglMakeCurrent(self.display, surface, surface, self.context) }
            == egl::EGL_FALSE
        {
            return Err(egl_err("eglMakeCurrent"));
        }
        // Wayland frame callbacks drive compositor vsync; swap interval 0 prevents blocking.
        // SAFETY: Valid active context & display.
        unsafe {
            let _ = egl::eglSwapInterval(self.display, 0);
        }
        if self.programs.is_none() {
            // SAFETY: Context is now current.
            let progs = unsafe { SharedGlPrograms::compile()? };
            self.programs = Some(progs);
            // SAFETY: Context is current; logging GL renderer string once.
            unsafe {
                let rend = gles::glGetString(gles::GL_RENDERER);
                let ver = gles::glGetString(gles::GL_VERSION);
                if !rend.is_null() && !ver.is_null() {
                    tracing::info!(
                        "GLES renderer: {} ({})",
                        CStr::from_ptr(rend.cast()).to_string_lossy(),
                        CStr::from_ptr(ver.cast()).to_string_lossy()
                    );
                }
            }
        }
        Ok(())
    }

    /// Unbind current surface/context on this thread.
    pub fn release_current(&self) {
        // SAFETY: Valid display.
        unsafe {
            let _ = egl::eglMakeCurrent(
                self.display,
                egl::EGL_NO_SURFACE,
                egl::EGL_NO_SURFACE,
                egl::EGL_NO_CONTEXT,
            );
        }
    }

    /// Explicitly destroy GL shader programs ONLY if this EGL context is currently bound.
    pub fn destroy_programs_if_current(&mut self) {
        // SAFETY: `eglGetCurrentContext` is thread-local and always safe to call.
        let is_current = unsafe { egl::eglGetCurrentContext() == self.context };
        if is_current && let Some(mut progs) = self.programs.take() {
            // SAFETY: Verified `self.context` is current above.
            unsafe { progs.destroy() };
        } else {
            self.programs = None;
        }
    }
}

impl Drop for EglState {
    fn drop(&mut self) {
        self.release_current();
        if self.context != egl::EGL_NO_CONTEXT {
            // SAFETY: Destroying owned EGLContext.
            unsafe {
                let _ = egl::eglDestroyContext(self.display, self.context);
            }
            self.context = egl::EGL_NO_CONTEXT;
        }
        if self.display != egl::EGL_NO_DISPLAY {
            // SAFETY: Terminating owned EGLDisplay.
            unsafe {
                let _ = egl::eglTerminate(self.display);
            }
            self.display = egl::EGL_NO_DISPLAY;
        }
        if !self.gles_dl_handle.is_null() {
            // SAFETY: Closing owned dlopen handle.
            unsafe {
                let _ = libc::dlclose(self.gles_dl_handle);
            }
            self.gles_dl_handle = ptr::null_mut();
        }
    }
}


