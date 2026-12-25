//! Explicit `zwp_linux_dmabuf_feedback_v1::main_device` EGL selection and DRM FD hygiene.
//!
//! # Responsibilities
//! - Follows Edge Gate B's empirically proven sequence for dual-GPU and `D3cold`-safe rendering:
//!   1. Inspects `/proc/self/fd` BEFORE EGL initialization via
//!      [`niridesk_wayland::dmabuf_device::parse_open_drm_render_fds`] to record pre-existing
//!      inherited `/dev/dri/*` descriptors (e.g. non-`O_CLOEXEC` parent launcher leaks) and emits a
//!      bounded non-destructive warning without closing arbitrary caller FDs.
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
//! - Zero GTK / GDK / Pixbuf / Cairo / Pango / MPV / tokio dependencies.

mod config;
mod context;
mod probe;
mod surface;

pub use context::StageEglContext;
pub use probe::{GbmDeviceProbe, probe_gbm_platform_availability};
pub use surface::StageWindowSurface;

#[cfg(test)]
mod tests;
