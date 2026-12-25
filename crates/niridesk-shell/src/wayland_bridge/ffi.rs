//! Direct `libgtk-4.so` / `libgobject-2.0.so` Wayland FFI shims and lazy `dlsym` resolution:
//!
//! - **What this module owns**: `GDK_AVAILABLE_IN_4_4` Wayland display/surface accessors, runtime
//!   GType checks (`g_type_check_instance_is_a`), and lazy `dlsym` lookup for
//!   `gdk_wayland_surface_force_next_commit` (`GDK_AVAILABLE_IN_4_18`).
//! - **Explicitly does NOT own**: Wayland protocol dispatch (`blur.rs`), input regions
//!   (`input_region.rs`), or GL DMA-BUF reclamation (`gl_reclaim.rs`).
//! - **Safety & ABI invariants**: Static imports never exceed GTK 4.12 / `GDK_AVAILABLE_IN_4_4`
//!   so GTK 4.12–4.16 systems link cleanly without `bindgen`; callers must verify GObject types
//!   via `g_type_check_instance_is_a` before invoking Wayland-specific accessors.

use std::ffi::c_void;
use std::sync::OnceLock;

// Direct FFI against `libgtk-4.so` (`GDK_AVAILABLE_IN_4_4` Wayland accessors) and `libgobject-2.0.so`
// runtime GType check — zero `bindgen` required!
// NOTE: `gdk_wayland_surface_force_next_commit` is `GDK_AVAILABLE_IN_4_18` and MUST NOT be
// statically imported here, or binaries will fail dynamic linking on GTK 4.12–4.16 (e.g. Ubuntu 24.04).
// SAFETY: Declarations match `libgtk-4.so` (`GDK_AVAILABLE_IN_4_4`) and `libgobject-2.0.so` ABI.
unsafe extern "C" {
    pub(super) fn g_type_check_instance_is_a(
        instance: *mut c_void,
        iface_type: glib::ffi::GType,
    ) -> i32;
    pub(super) fn gdk_wayland_display_get_type() -> glib::ffi::GType;
    pub(super) fn gdk_wayland_surface_get_type() -> glib::ffi::GType;
    pub(super) fn gdk_wayland_display_get_wl_display(
        display: *mut gdk4::ffi::GdkDisplay,
    ) -> *mut c_void;
    pub(super) fn gdk_wayland_surface_get_wl_surface(
        surface: *mut gdk4::ffi::GdkSurface,
    ) -> *mut c_void;
}

pub(super) type ForceNextCommitFn = unsafe extern "C" fn(*mut gdk4::ffi::GdkSurface);

/// Lazily resolve `gdk_wayland_surface_force_next_commit` (`GDK_AVAILABLE_IN_4_18`) via `dlsym`
/// so GTK 4.12–4.16 systems link cleanly and fall back to `wl_surface::commit()`.
pub(super) fn resolve_force_next_commit() -> Option<ForceNextCommitFn> {
    static SYMBOL: OnceLock<Option<ForceNextCommitFn>> = OnceLock::new();
    *SYMBOL.get_or_init(|| {
        // SAFETY: `RTLD_DEFAULT` with a static NUL-terminated C symbol name is valid for `dlsym`.
        let ptr = unsafe {
            libc::dlsym(
                libc::RTLD_DEFAULT,
                c"gdk_wayland_surface_force_next_commit".as_ptr(),
            )
        };
        if ptr.is_null() {
            None
        } else {
            // SAFETY: Matches `void gdk_wayland_surface_force_next_commit(GdkSurface *)` in
            // `<gdk/wayland/gdkwaylandsurface.h>`.
            Some(unsafe { std::mem::transmute::<*mut c_void, ForceNextCommitFn>(ptr) })
        }
    })
}
