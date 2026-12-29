//! Native GDK4-Wayland surface bridge facade:
//!
//! - **What this module owns**: Thin re-export boundary uniting click-through input regions
//!   (`input_region`), foreign `wl_display` / `wl_surface` compositor blur binding (`blur`),
//!   runtime-resolved GTK4/GObject Wayland ABI shims (`ffi`), and coalesced `LOW`-priority
//!   `GdkGLContext` DMA-BUF reclamation (`gl_reclaim`).
//! - **Explicitly does NOT own**: Layer-shell surface construction (`surfaces/`), compositor
//!   IPC or daemon lifecycle (`daemon/`), or Wayland protocol codegen (`niridesk-wayland`).
//! - **Safety & degradation invariants**: Preserves GTK 4.12 static ABI compatibility via lazy
//!   `dlsym` resolution, keeps all main-thread hooks non-blocking with `WeakRef` surface tracking,
//!   and degrades silently on headless, X11/Broadway, Vulkan, or Cairo backends.

mod blur;
mod ffi;
mod gl_reclaim;
mod input_region;
#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) use blur::compute_blur_region_rect;
pub use blur::WaylandBlurManager;
#[cfg(test)]
pub(crate) use ffi::tune_socket_send_buffer_fd;
pub use ffi::tune_default_wayland_display_send_buffer;
#[cfg(test)]
pub(crate) use gl_reclaim::is_gl_renderer_type_name;
pub use gl_reclaim::{
    cancel_pending_gl_dmabuf_reclaim, register_gl_reclaim_surface, schedule_gl_dmabuf_reclaim,
    window_uses_gl_renderer,
};
#[cfg(test)]
pub(crate) use input_region::create_empty_input_region;
pub use input_region::{apply_empty_input_region, install_click_through_guard};

/// gtk-layer-shell can assert before its own feature probe on non-Wayland
/// displays. Check the live GDK object, even if WAYLAND_DISPLAY is set. Use
/// the type name to reject unknown backends without panicking or adding ABI.
pub(crate) fn layer_shell_supported() -> bool {
    use gdk4::prelude::{DisplayExt, ObjectExt};
    gdk4::Display::default().is_some_and(|display| {
        display.type_().name() == "GdkWaylandDisplay"
            && !display.is_closed()
            && gtk4_layer_shell::is_supported()
    })
}
