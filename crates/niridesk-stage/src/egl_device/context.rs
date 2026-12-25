//! Single shared EGL 1.5 / OpenGL ES 3.2 (fallback 3.0) context bound to `main_device`.
//!
//! # Responsibilities
//! - Initializes `EGL_PLATFORM_WAYLAND_KHR` with `NULL` attributes (Edge Gate B proven path) and
//!   verifies that `EGL_DEVICE_EXT` matches the compositor's `zwp_linux_dmabuf_feedback_v1`
//!   `main_device` render node.
//! - Chooses an RGBA8 OpenGL ES 3 window config and creates one shared ES 3.2 (fallback 3.0)
//!   context.
//! - Enforces `eglSwapInterval(0)` on every `make_current` (locked Constraint #4) and tracks
//!   inherited vs. self-opened `/dev/dri/*` FDs for `D3cold` hygiene checks.
//!
//! # Non-Responsibilities
//! - Does NOT open secondary DRM nodes, hardcode PCI bus IDs, or call `eglSwapInterval(1)`.
//! - Does NOT compile shaders or own Wayland layer-shell protocol objects.
//!
//! # Safety & Invariants
//! - Every `unsafe` block carries an explicit `// SAFETY:` justification.
//! - Failed initialization paths terminate the unowned `EGLDisplay` via [`terminate_display_if_valid`].

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use niridesk_wayland::dmabuf_device::{
    DrmRenderNodeInfo, parse_open_drm_render_fds, resolve_render_node_for_dev_t,
};

use crate::ffi::cstr_to_string_opt;
use crate::ffi::egl::{
    EGL_NO_DISPLAY, EGL_NO_SURFACE, EGL_OPENGL_ES_API, EGL_PLATFORM_WAYLAND_KHR, EGL_TRUE,
    EGL_VERSION, EGLint, EglDeviceQueryProcs, eglBindAPI, eglGetPlatformDisplay, eglInitialize,
    eglMakeCurrent, eglQueryString, eglSwapBuffers, enforce_swap_interval_zero,
};
use crate::ffi::gles::{GL_RENDERER, GL_VERSION, glGetString};

use super::config::{
    choose_rgba8_es3_config, create_shared_gles_context, egl_err, terminate_display_if_valid,
};

use super::probe::{
    GbmDeviceProbe, MAX_LOGGED_INHERITED_DRM_FDS, filter_self_opened_non_main_drm_fds,
    paths_match_ignoring_deleted, probe_gbm_platform_availability,
};
use super::surface::{
    EglCore, StageWindowSurface, create_window_surface_on, resize_window_surface_on,
};

/// Single shared EGL 1.5 / OpenGL ES 3.2 (fallback 3.0) context bound to the compositor's
/// `main_device` render node with mandatory `eglSwapInterval(0)`.
pub struct StageEglContext {
    core: Rc<EglCore>,
    egl_version: String,
    gles_major: i32,
    gles_minor: i32,
    main_device_info: Option<DrmRenderNodeInfo>,
    bound_render_node: Option<PathBuf>,
    inherited_drm_fds: Vec<(i32, PathBuf)>,
    gbm_probe: GbmDeviceProbe,
    swap_interval: Cell<i32>,
    gl_renderer: RefCell<String>,
    gl_version: RefCell<String>,
}

impl StageEglContext {
    /// Initialize EGL on `wl_display_ptr` and verify `main_device` binding without opening any
    /// secondary GPU render node.
    ///
    /// # Safety
    /// `wl_display_ptr` must be a valid, non-null `*mut wl_display` that remains alive until
    /// `self` and all [`StageWindowSurface`] values created from it are dropped.
    pub unsafe fn new(
        wl_display_ptr: *mut c_void,
        main_device_dev_t: Option<u64>,
    ) -> Result<Self, String> {
        if wl_display_ptr.is_null() {
            return Err("wl_display pointer is null".to_string());
        }

        // Snapshot pre-existing `/dev/dri/*` FDs BEFORE touching EGL so leaked parent launcher FDs
        // (e.g. Electron non-O_CLOEXEC descriptors) are accurately separated from self-opened FDs.
        let inherited_drm_fds = parse_open_drm_render_fds(Path::new("/proc/self/fd"));
        if !inherited_drm_fds.is_empty() {
            let preview_len = inherited_drm_fds.len().min(MAX_LOGGED_INHERITED_DRM_FDS);
            tracing::warn!(
                inherited_count = inherited_drm_fds.len(),
                inherited = ?&inherited_drm_fds[..preview_len],
                "detected inherited /dev/dri/* file descriptor(s) from parent process before EGL init"
            );
        }

        // Resolve compositor `main_device` strictly via stat() + sysfs (never opens /dev/dri/*).
        let main_device_info = main_device_dev_t.and_then(resolve_render_node_for_dev_t);
        if let Some(dev_t) = main_device_dev_t
            && main_device_info.is_none()
        {
            tracing::warn!(
                dev_t,
                "could not resolve zwp_linux_dmabuf main_device dev_t to a render node via sysfs"
            );
        }

        let gbm_probe = probe_gbm_platform_availability();

        // Edge Gate B proven path: pass NULL attributes so Mesa binds `main_device` internally
        // via `zwp_linux_dmabuf_feedback_v1` (Mesa ignores `EGL_DEVICE_EXT` on Wayland).
        // SAFETY: Caller guarantees `wl_display_ptr` is a valid live `wl_display`.
        let dpy = unsafe {
            eglGetPlatformDisplay(EGL_PLATFORM_WAYLAND_KHR, wl_display_ptr, std::ptr::null())
        };
        if dpy == EGL_NO_DISPLAY {
            return Err(format!(
                "eglGetPlatformDisplay(EGL_PLATFORM_WAYLAND_KHR) failed: 0x{:x}",
                egl_err()
            ));
        }

        let mut major: EGLint = 0;
        let mut minor: EGLint = 0;
        // SAFETY: `dpy` is non-null; `major` and `minor` are writable stack locals.
        if unsafe { eglInitialize(dpy, &mut major, &mut minor) } != EGL_TRUE {
            let err = egl_err();
            terminate_display_if_valid(dpy);
            return Err(format!("eglInitialize failed: 0x{err:x}"));
        }

        // SAFETY: `dpy` is an initialized EGLDisplay and `eglQueryString` returns NULL or a
        // static NUL-terminated string.
        let egl_version = unsafe { cstr_to_string_opt(eglQueryString(dpy, EGL_VERSION)) }
            .unwrap_or_else(|| format!("{major}.{minor}"));

        // SAFETY: Valid initialized `dpy`.
        if unsafe { eglBindAPI(EGL_OPENGL_ES_API) } != EGL_TRUE {
            let err = egl_err();
            terminate_display_if_valid(dpy);
            return Err(format!("eglBindAPI(EGL_OPENGL_ES_API) failed: 0x{err:x}"));
        }

        // Verify the active EGL device matches the compositor's advertised `main_device`.
        let bound_render_node = match EglDeviceQueryProcs::load() {
            // SAFETY: `dpy` is a valid initialized `EGLDisplay`.
            Ok(procs) => unsafe { procs.render_node_path(dpy) }.map(PathBuf::from),
            Err(err) => {
                tracing::warn!(%err, "EGL_EXT_device_query unavailable; skipping render-node match");
                None
            }
        };

        if let (Some(expected), Some(bound)) = (&main_device_info, &bound_render_node)
            && !paths_match_ignoring_deleted(bound, &expected.render_node_path)
        {
            let err_msg = format!(
                "EGL bound render node '{}' does not match compositor main_device '{}' (GBM fallback status: {})",
                bound.display(),
                expected.render_node_path.display(),
                gbm_probe.detail
            );
            terminate_display_if_valid(dpy);
            return Err(err_msg);
        }

        let config = match choose_rgba8_es3_config(dpy) {
            Ok(cfg) => cfg,
            Err(err) => {
                terminate_display_if_valid(dpy);
                return Err(err);
            }
        };

        let (ctx, gles_major, gles_minor) = match create_shared_gles_context(dpy, config) {
            Ok(tuple) => tuple,
            Err(err) => {
                terminate_display_if_valid(dpy);
                return Err(err);
            }
        };

        let core = Rc::new(EglCore {
            dpy,
            ctx,
            config,
            active_surface: Cell::new(EGL_NO_SURFACE),
        });

        Ok(Self {
            core,
            egl_version,
            gles_major,
            gles_minor,
            main_device_info,
            bound_render_node,
            inherited_drm_fds,
            gbm_probe,
            swap_interval: Cell::new(0),
            gl_renderer: RefCell::new(String::new()),
            gl_version: RefCell::new(String::new()),
        })
    }

    /// Create a transparent-capable RGBA8 `wl_egl_window` surface backed by `wl_surface_ptr`.
    ///
    /// # Safety
    /// `wl_surface_ptr` must be a valid `*mut wl_surface` belonging to the `wl_display` used to
    /// create `self`, and must outlive the returned [`StageWindowSurface`].
    pub unsafe fn create_window_surface(
        &self,
        wl_surface_ptr: *mut c_void,
        width: i32,
        height: i32,
    ) -> Result<StageWindowSurface, String> {
        // SAFETY: Caller satisfies the `wl_surface_ptr` validity and lifetime contract.
        unsafe { create_window_surface_on(&self.core, wl_surface_ptr, width, height) }
    }

    /// Resize an existing [`StageWindowSurface`] in physical buffer pixels.
    pub fn resize_window_surface(&self, surface: &mut StageWindowSurface, width: i32, height: i32) {
        resize_window_surface_on(surface, width, height);
    }

    /// Make `surface` current on the shared EGL context and **ALWAYS enforce `eglSwapInterval(0)`**.
    pub fn make_current(&self, surface: &StageWindowSurface) -> Result<(), String> {
        // SAFETY: `self.core.dpy`, `surface.egl_surface`, and `self.core.ctx` are valid handles.
        if unsafe {
            eglMakeCurrent(
                self.core.dpy,
                surface.egl_surface,
                surface.egl_surface,
                self.core.ctx,
            )
        } != EGL_TRUE
        {
            return Err(format!("eglMakeCurrent failed: 0x{:x}", egl_err()));
        }
        self.core.active_surface.set(surface.egl_surface);

        // Locked Constraint #4: strictly enforce swap interval 0 on every bind; pacing is driven
        // solely by per-surface `wl_surface::frame` callbacks.
        // SAFETY: `self.core.dpy` is initialized and `surface.egl_surface` is current on this thread.
        if let Err(err) = unsafe { enforce_swap_interval_zero(self.core.dpy) } {
            return Err(format!("eglSwapInterval(0) failed: 0x{err:x}"));
        }
        self.swap_interval.set(0);

        if self.gl_renderer.borrow().is_empty() {
            // SAFETY: Context is current on this thread; `glGetString(GL_RENDERER)` returns NULL
            // or a static NUL-terminated string.
            let renderer = unsafe { cstr_to_string_opt(glGetString(GL_RENDERER).cast()) }
                .unwrap_or_else(|| "unknown".to_string());
            // SAFETY: Context is current on this thread; `glGetString(GL_VERSION)` returns NULL
            // or a static NUL-terminated string.
            let version = unsafe { cstr_to_string_opt(glGetString(GL_VERSION).cast()) }
                .unwrap_or_else(|| format!("OpenGL ES {}.{}", self.gles_major, self.gles_minor));
            *self.gl_renderer.borrow_mut() = renderer;
            *self.gl_version.borrow_mut() = version;
        }
        Ok(())
    }

    /// Swap buffers for `surface` (caller must have bound it with [`Self::make_current`]).
    pub fn swap_buffers(&self, surface: &StageWindowSurface) -> Result<(), String> {
        // SAFETY: `self.core.dpy` and `surface.egl_surface` are valid and current.
        if unsafe { eglSwapBuffers(self.core.dpy, surface.egl_surface) } != EGL_TRUE {
            return Err(format!("eglSwapBuffers failed: 0x{:x}", egl_err()));
        }
        Ok(())
    }

    pub fn egl_version(&self) -> &str {
        &self.egl_version
    }

    pub fn gles_version_tuple(&self) -> (i32, i32) {
        (self.gles_major, self.gles_minor)
    }

    pub fn gl_renderer(&self) -> String {
        self.gl_renderer.borrow().clone()
    }

    pub fn gl_version(&self) -> String {
        self.gl_version.borrow().clone()
    }

    pub fn swap_interval(&self) -> i32 {
        self.swap_interval.get()
    }

    pub fn main_device_info(&self) -> Option<&DrmRenderNodeInfo> {
        self.main_device_info.as_ref()
    }

    pub fn bound_render_node(&self) -> Option<&Path> {
        self.bound_render_node.as_deref()
    }

    pub fn main_device_matches_bound(&self) -> bool {
        match (&self.main_device_info, &self.bound_render_node) {
            (Some(expected), Some(bound)) => {
                paths_match_ignoring_deleted(bound, &expected.render_node_path)
            }
            _ => false,
        }
    }

    pub fn inherited_drm_fds(&self) -> &[(i32, PathBuf)] {
        &self.inherited_drm_fds
    }

    pub fn gbm_probe(&self) -> &GbmDeviceProbe {
        &self.gbm_probe
    }

    /// Return any `/dev/dri/*` FDs opened by **this process itself** (excluding pre-existing
    /// inherited parent FDs) that do not point to the active `main_device` / bound render node.
    pub fn self_opened_non_main_drm_fds(&self) -> Vec<(i32, PathBuf)> {
        let allowed = self
            .bound_render_node
            .as_deref()
            .or_else(|| self.main_device_info.as_ref().map(|i| i.render_node_path.as_path()));
        let current = parse_open_drm_render_fds(Path::new("/proc/self/fd"));
        filter_self_opened_non_main_drm_fds(current, &self.inherited_drm_fds, allowed)
    }
}
