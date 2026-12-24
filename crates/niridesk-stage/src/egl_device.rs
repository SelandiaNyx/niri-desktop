//! Explicit `zwp_linux_dmabuf_feedback_v1::main_device` EGL selection and DRM FD hygiene.
//!
//! # Responsibilities
//! - Follows Edge Gate B's empirically proven sequence for dual-GPU and `D3cold`-safe rendering:
//!   1. Inspects `/proc/self/fd` BEFORE EGL initialization via
//!      [`niridesk_wayland::dmabuf_device::parse_open_drm_render_fds`] to record pre-existing
//!      inherited `/dev/dri/*` descriptors (e.g. non-`O_CLOEXEC` parent launcher leaks) and emits a
//!      non-destructive warning without closing arbitrary caller FDs.
//!   2. Resolves the compositor's `main_device` `dev_t` strictly via non-opening `stat()` + sysfs
//!      lookups ([`niridesk_wayland::dmabuf_device::resolve_render_node_for_dev_t`]).
//!   3. Initializes `EGL_PLATFORM_WAYLAND_KHR` with `NULL` attributes (because Mesa ignores
//!      `EGL_DEVICE_EXT` on Wayland and binds `main_device` internally), then queries
//!      `EGL_DEVICE_EXT` + `EGL_DRM_RENDER_NODE_FILE_EXT` to verify exact render-node equality.
//!   4. Exposes [`probe_gbm_platform_availability`] (`GbmDeviceProbe`) to check
//!      `EGL_PLATFORM_GBM_KHR` fallback readiness without opening any non-main render node.
//!   5. Creates **ONE** shared OpenGL ES 3.2 `EGLContext` (clean 3.0 fallback) and enforces
//!      `eglSwapInterval(dpy, 0)` on every `make_current` (locked Constraint #4).
//!
//! # Non-Responsibilities
//! - Does NOT hardcode any PCI bus address, GPU vendor, or `/dev/dri/renderD*` path.
//! - Does NOT open secondary DRM nodes or call `eglSwapInterval(1)`.
//! - Does NOT compile shaders or own Wayland layer-shell protocol objects.
//!
//! # Safety & Invariants
//! - Uses `Rc<EglCore>` so every [`StageWindowSurface`] (`eglDestroySurface` +
//!   `wl_egl_window_destroy`) is guaranteed to drop BEFORE `eglDestroyContext` and `eglTerminate`.
//! - Callers must drop [`StageGpuPipeline`](crate::gpu_pipeline::StageGpuPipeline), all
//!   [`StageWindowSurface`] instances, and [`StageEglContext`] BEFORE disconnecting Wayland.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use niridesk_wayland::dmabuf_device::{
    DrmRenderNodeInfo, parse_open_drm_render_fds, resolve_render_node_for_dev_t,
};

use crate::ffi::cstr_to_string_opt;
use crate::ffi::egl::{
    EGL_ALPHA_SIZE, EGL_BLUE_SIZE, EGL_CONTEXT_MAJOR_VERSION, EGL_CONTEXT_MINOR_VERSION,
    EGL_DEPTH_SIZE, EGL_EXTENSIONS, EGL_GREEN_SIZE, EGL_NO_CONTEXT, EGL_NO_DISPLAY, EGL_NO_SURFACE,
    EGL_NONE, EGL_OPENGL_ES_API, EGL_OPENGL_ES3_BIT, EGL_PLATFORM_WAYLAND_KHR, EGL_RED_SIZE,
    EGL_RENDERABLE_TYPE, EGL_STENCIL_SIZE, EGL_SURFACE_TYPE, EGL_TRUE, EGL_VERSION, EGL_WINDOW_BIT,
    EGLConfig, EGLContext, EGLDisplay, EGLSurface, EGLint, EglDeviceQueryProcs, GbmLib,
    eglBindAPI, eglChooseConfig, eglCreateContext, eglCreatePlatformWindowSurface,
    eglCreateWindowSurface, eglDestroyContext, eglDestroySurface, eglGetError,
    eglGetPlatformDisplay, eglInitialize, eglMakeCurrent, eglQueryString, eglReleaseThread,
    eglSwapBuffers, eglTerminate, enforce_swap_interval_zero, wl_egl_window, wl_egl_window_create,
    wl_egl_window_destroy, wl_egl_window_resize,
};
use crate::ffi::gles::{GL_RENDERER, GL_VERSION, glGetString};

/// Non-opening readiness report for the explicit `EGL_PLATFORM_GBM_KHR` fallback path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GbmDeviceProbe {
    pub libgbm_available: bool,
    pub egl_platform_gbm_supported: bool,
    pub detail: String,
}

/// Inspect `libgbm.so.1` and EGL client extensions without opening any `/dev/dri/*` node.
pub fn probe_gbm_platform_availability() -> GbmDeviceProbe {
    let libgbm_res = GbmLib::load();
    let libgbm_available = libgbm_res.is_ok();
    drop(libgbm_res);

    // SAFETY: Querying `EGL_EXTENSIONS` on `EGL_NO_DISPLAY` returns client extensions without
    // initializing any GPU display or opening DRM device nodes.
    let client_exts = unsafe { cstr_to_string_opt(eglQueryString(EGL_NO_DISPLAY, EGL_EXTENSIONS)) }
        .unwrap_or_default();
    let egl_platform_gbm_supported = client_exts
        .split_ascii_whitespace()
        .any(|ext| ext == "EGL_KHR_platform_gbm" || ext == "EGL_MESA_platform_gbm");

    let detail = match (libgbm_available, egl_platform_gbm_supported) {
        (true, true) => "libgbm.so.1 + EGL_PLATFORM_GBM_KHR ready (non-opening probe)".to_string(),
        (true, false) => "libgbm.so.1 present but EGL_KHR/MESA_platform_gbm missing".to_string(),
        (false, true) => "EGL_PLATFORM_GBM_KHR advertised but libgbm.so.1 unavailable".to_string(),
        (false, false) => "neither libgbm.so.1 nor EGL_PLATFORM_GBM_KHR available".to_string(),
    };

    GbmDeviceProbe {
        libgbm_available,
        egl_platform_gbm_supported,
        detail,
    }
}

struct EglCore {
    dpy: EGLDisplay,
    ctx: EGLContext,
    config: EGLConfig,
    active_surface: Cell<EGLSurface>,
}

impl Drop for EglCore {
    fn drop(&mut self) {
        // SAFETY: All `StageWindowSurface` handles hold an `Rc<EglCore>`, so by the time this runs
        // every window surface has already been destroyed. Unbind before destroying the context
        // and terminating the display.
        unsafe {
            let _ = eglMakeCurrent(self.dpy, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
            if self.ctx != EGL_NO_CONTEXT {
                let _ = eglDestroyContext(self.dpy, self.ctx);
            }
            if self.dpy != EGL_NO_DISPLAY {
                let _ = eglTerminate(self.dpy);
            }
            let _ = eglReleaseThread();
        }
    }
}

/// Owned `wl_egl_window` + `EGLSurface` pair destroyed strictly before [`StageEglContext`].
pub struct StageWindowSurface {
    core: Rc<EglCore>,
    egl_window: *mut wl_egl_window,
    egl_surface: EGLSurface,
    width: i32,
    height: i32,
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
            if self.core.active_surface.get() == self.egl_surface {
                let _ =
                    eglMakeCurrent(self.core.dpy, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
                self.core.active_surface.set(EGL_NO_SURFACE);
            }
            if self.egl_surface != EGL_NO_SURFACE {
                let _ = eglDestroySurface(self.core.dpy, self.egl_surface);
                self.egl_surface = EGL_NO_SURFACE;
            }
            if !self.egl_window.is_null() {
                wl_egl_window_destroy(self.egl_window);
                self.egl_window = std::ptr::null_mut();
            }
        }
    }
}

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
            tracing::warn!(
                inherited = ?inherited_drm_fds,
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
            unsafe {
                let _ = eglTerminate(dpy);
            }
            return Err(format!("eglInitialize failed: 0x{err:x}"));
        }

        let egl_version = unsafe { cstr_to_string_opt(eglQueryString(dpy, EGL_VERSION)) }
            .unwrap_or_else(|| format!("{major}.{minor}"));

        // SAFETY: Valid initialized `dpy`.
        if unsafe { eglBindAPI(EGL_OPENGL_ES_API) } != EGL_TRUE {
            let err = egl_err();
            unsafe {
                let _ = eglTerminate(dpy);
            }
            return Err(format!("eglBindAPI(EGL_OPENGL_ES_API) failed: 0x{err:x}"));
        }

        // Verify the active EGL device matches the compositor's advertised `main_device`.
        let bound_render_node = match EglDeviceQueryProcs::load() {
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
            // SAFETY: `dpy` was initialized above and no context has been created or bound on it.
            unsafe {
                let _ = eglTerminate(dpy);
            }
            return Err(err_msg);
        }

        let config = match choose_rgba8_es3_config(dpy) {
            Ok(cfg) => cfg,
            Err(err) => {
                // SAFETY: `dpy` was initialized above and no context has been created or bound on it.
                unsafe {
                    let _ = eglTerminate(dpy);
                }
                return Err(err);
            }
        };

        let (ctx, gles_major, gles_minor) = match create_shared_gles_context(dpy, config) {
            Ok(tuple) => tuple,
            Err(err) => {
                // SAFETY: `dpy` was initialized above and no context was successfully returned.
                unsafe {
                    let _ = eglTerminate(dpy);
                }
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
        // SAFETY: `self.core.dpy`, `self.core.config`, and `egl_window` are valid live pointers.
        let mut egl_surface = unsafe {
            eglCreatePlatformWindowSurface(
                self.core.dpy,
                self.core.config,
                egl_window.cast::<c_void>(),
                std::ptr::null(),
            )
        };
        if egl_surface == EGL_NO_SURFACE {
            egl_surface = unsafe {
                eglCreateWindowSurface(
                    self.core.dpy,
                    self.core.config,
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
            core: Rc::clone(&self.core),
            egl_window,
            egl_surface,
            width: w,
            height: h,
        })
    }

    /// Resize an existing [`StageWindowSurface`] in physical buffer pixels.
    pub fn resize_window_surface(&self, surface: &mut StageWindowSurface, width: i32, height: i32) {
        let w = width.max(1);
        let h = height.max(1);
        if surface.width == w && surface.height == h {
            return;
        }
        // SAFETY: `surface.egl_window` is live and non-null.
        unsafe {
            wl_egl_window_resize(surface.egl_window, w, h, 0, 0);
        }
        surface.width = w;
        surface.height = h;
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
            // SAFETY: Context is current on this thread.
            let renderer = unsafe { cstr_to_string_opt(glGetString(GL_RENDERER).cast()) }
                .unwrap_or_else(|| "unknown".to_string());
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
        current
            .into_iter()
            .filter(|(fd, path)| !self.inherited_drm_fds.iter().any(|(ifd, ip)| ifd == fd && ip == path))
            .filter(|(_, path)| match allowed {
                Some(expected) => !paths_match_ignoring_deleted(path, expected),
                None => true,
            })
            .collect()
    }
}

fn choose_rgba8_es3_config(dpy: EGLDisplay) -> Result<EGLConfig, String> {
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

fn create_shared_gles_context(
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

fn egl_err() -> EGLint {
    // SAFETY: `eglGetError` is always safe to call to fetch the thread-local EGL error code.
    unsafe { eglGetError() }
}

fn paths_match_ignoring_deleted(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| {
        let s = p.to_string_lossy();
        s.strip_suffix(" (deleted)").unwrap_or(&s).to_string()
    };
    norm(a) == norm(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gbm_probe_runs_without_opening_any_drm_device_fds() {
        let before = parse_open_drm_render_fds(Path::new("/proc/self/fd"));
        let probe = probe_gbm_platform_availability();
        let after = parse_open_drm_render_fds(Path::new("/proc/self/fd"));
        assert_eq!(before, after, "GbmDeviceProbe must not open any /dev/dri/* FD");
        assert!(!probe.detail.is_empty());
    }

    #[test]
    fn paths_match_strips_deleted_suffix() {
        assert!(paths_match_ignoring_deleted(
            Path::new("/dev/dri/renderD129 (deleted)"),
            Path::new("/dev/dri/renderD129")
        ));
        assert!(!paths_match_ignoring_deleted(
            Path::new("/dev/dri/renderD128"),
            Path::new("/dev/dri/renderD129")
        ));
    }
}
