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

use glib::translate::ToGlibPtr;

/// Target send-buffer headroom for GDK's Wayland Unix socket so rapid 240 Hz bursts cannot hit
/// GTK 4.24's fatal `_exit(1)` on transient `wl_display_flush()` `EAGAIN`.
pub(super) const WAYLAND_DISPLAY_SO_SNDBUF_TARGET_BYTES: libc::c_int = 2 * 1024 * 1024;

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
type WlDisplayGetFdFn = unsafe extern "C" fn(*mut c_void) -> libc::c_int;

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

/// Lazily resolve `wl_display_get_fd` via `dlsym` so no extra static `libwayland-client` import
/// is required while preserving full compatibility with GTK 4.12+.
fn resolve_wl_display_get_fd() -> Option<WlDisplayGetFdFn> {
    static SYMBOL: OnceLock<Option<WlDisplayGetFdFn>> = OnceLock::new();
    *SYMBOL.get_or_init(|| {
        // SAFETY: `RTLD_DEFAULT` with a static NUL-terminated C symbol name is valid for `dlsym`.
        let ptr = unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"wl_display_get_fd".as_ptr()) };
        if ptr.is_null() {
            None
        } else {
            // SAFETY: Matches `int wl_display_get_fd(struct wl_display *)` in
            // `<wayland-client-core.h>`.
            Some(unsafe { std::mem::transmute::<*mut c_void, WlDisplayGetFdFn>(ptr) })
        }
    })
}

fn read_socket_sndbuf(fd: libc::c_int) -> Option<libc::c_int> {
    let mut val: libc::c_int = 0;
    let mut len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
    // SAFETY: `val` is a valid initialized `c_int` buffer whose byte size is stored in `len`.
    let rc = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_SNDBUF,
            (&raw mut val).cast::<c_void>(),
            &raw mut len,
        )
    };
    (rc == 0 && len == std::mem::size_of::<libc::c_int>() as libc::socklen_t).then_some(val)
}

/// Raise `SO_SNDBUF` on a Unix/Wayland socket FD to at least `target_bytes` without ever shrinking
/// an already-larger buffer. Returns the effective kernel-reported `SO_SNDBUF` value.
pub(crate) fn tune_socket_send_buffer_fd(
    fd: libc::c_int,
    target_bytes: libc::c_int,
) -> Option<libc::c_int> {
    if fd < 0 || target_bytes <= 0 {
        return None;
    }
    let current = read_socket_sndbuf(fd)?;
    if current >= target_bytes {
        return Some(current);
    }
    let desired = target_bytes;
    // SAFETY: `desired` is a valid initialized `c_int` passed for reading with its exact size.
    let rc = unsafe {
        libc::setsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_SNDBUF,
            (&raw const desired).cast::<c_void>(),
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        )
    };
    if rc != 0 {
        return Some(current);
    }
    read_socket_sndbuf(fd).or(Some(current))
}

/// Raise GDK's default `GdkWaylandDisplay` socket `SO_SNDBUF` to `2 MiB` so transient compositor
/// pauses during 240 Hz burst transitions do not trigger GTK 4.24's fatal `wl_display_flush EAGAIN`.
pub fn tune_default_wayland_display_send_buffer() -> Option<libc::c_int> {
    let display = gdk4::Display::default()?;
    let disp_ptr: *mut gdk4::ffi::GdkDisplay = display.to_glib_none().0;
    if disp_ptr.is_null() {
        return None;
    }
    // SAFETY: `disp_ptr` is a valid `GdkDisplay` GObject instance kept alive by `display`.
    let is_wayland = unsafe {
        g_type_check_instance_is_a(disp_ptr.cast::<c_void>(), gdk_wayland_display_get_type()) != 0
    };
    if !is_wayland {
        return None;
    }
    // SAFETY: Verified `GdkWaylandDisplay` via runtime GType check above.
    let wl_display = unsafe { gdk_wayland_display_get_wl_display(disp_ptr) };
    if wl_display.is_null() {
        return None;
    }
    let wl_display_get_fd = resolve_wl_display_get_fd()?;
    // SAFETY: `wl_display` is a live `struct wl_display *` owned by `display`.
    let fd = unsafe { wl_display_get_fd(wl_display) };
    tune_socket_send_buffer_fd(fd, WAYLAND_DISPLAY_SO_SNDBUF_TARGET_BYTES)
}
