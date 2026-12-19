//! Native GDK4-Wayland surface bridge:
//! 1. Click-through empty `0×0` `cairo::Region` input-region helper (`gdk4::Surface::set_input_region`)
//!    so `selandia-osd` and `selandia-wallpaper` never intercept pointer clicks or steal focus.
//! 2. Foreign `wl_display` / `wl_surface` bridge binding `ext_background_effect_manager_v1`
//!    (`selandia_wayland::SurfaceBlurEffect`) directly onto GTK4 glass layer surfaces.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::OnceLock;

use gdk4::prelude::*;
use glib::translate::ToGlibPtr;
use gtk4::prelude::*;
use selandia_wayland::official::ext_background_effect_v1::{
    ext_background_effect_manager_v1::{self, ExtBackgroundEffectManagerV1},
    ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1,
};
use selandia_wayland::wayland_client::backend::{Backend, ObjectId};
use selandia_wayland::wayland_client::protocol::{
    wl_compositor, wl_region, wl_registry, wl_surface,
};
use selandia_wayland::wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, delegate_noop,
};
use selandia_wayland::{BlurRegionRect, SurfaceBlurEffect};

// Direct FFI against `libgtk-4.so` (`GDK_AVAILABLE_IN_4_4` Wayland accessors) and `libgobject-2.0.so`
// runtime GType check — zero `bindgen` required!
// NOTE: `gdk_wayland_surface_force_next_commit` is `GDK_AVAILABLE_IN_4_18` and MUST NOT be
// statically imported here, or binaries will fail dynamic linking on GTK 4.12–4.16 (e.g. Ubuntu 24.04).
unsafe extern "C" {
    fn g_type_check_instance_is_a(instance: *mut c_void, iface_type: glib::ffi::GType) -> i32;
    fn gdk_wayland_display_get_type() -> glib::ffi::GType;
    fn gdk_wayland_surface_get_type() -> glib::ffi::GType;
    fn gdk_wayland_display_get_wl_display(display: *mut gdk4::ffi::GdkDisplay) -> *mut c_void;
    fn gdk_wayland_surface_get_wl_surface(surface: *mut gdk4::ffi::GdkSurface) -> *mut c_void;
}

type ForceNextCommitFn = unsafe extern "C" fn(*mut gdk4::ffi::GdkSurface);

/// Lazily resolve `gdk_wayland_surface_force_next_commit` (`GDK_AVAILABLE_IN_4_18`) via `dlsym`
/// so GTK 4.12–4.16 systems link cleanly and fall back to `wl_surface::commit()`.
fn resolve_force_next_commit() -> Option<ForceNextCommitFn> {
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

/// Apply an empty `0×0` `cairo::Region` input region onto `window`'s underlying `gdk4::Surface`
/// so pointer clicks, drags, and scroll events pass 100% straight through to client windows below.
pub fn apply_empty_input_region(window: &impl IsA<gtk4::Window>) {
    if let Some(surface) = window.as_ref().surface() {
        let empty = cairo::Region::create();
        debug_assert_eq!(empty.num_rectangles(), 0);
        surface.set_input_region(Some(&empty));
    }
}

/// Permanently wire `window` as a click-through, non-focusable surface (`realize` + `map` + layout).
pub fn install_click_through_guard(window: &impl IsA<gtk4::Window>) {
    let win = window.as_ref();
    win.set_focusable(false);
    win.set_can_focus(false);
    win.set_can_target(false);

    win.connect_realize(|w| {
        apply_empty_input_region(w);
    });
    win.connect_map(|w| {
        apply_empty_input_region(w);
    });
}

struct BlurRegistryState {
    compositor: Option<wl_compositor::WlCompositor>,
    effect_mgr: Option<ExtBackgroundEffectManagerV1>,
    blur_supported: bool,
}

impl Dispatch<wl_registry::WlRegistry, ()> for BlurRegistryState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_compositor" if state.compositor.is_none() => {
                    state.compositor = Some(registry.bind::<wl_compositor::WlCompositor, _, _>(
                        name,
                        version.min(6),
                        qh,
                        (),
                    ));
                }
                "ext_background_effect_manager_v1" if state.effect_mgr.is_none() => {
                    state.effect_mgr = Some(registry.bind::<ExtBackgroundEffectManagerV1, _, _>(
                        name,
                        version.min(1),
                        qh,
                        (),
                    ));
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<ExtBackgroundEffectManagerV1, ()> for BlurRegistryState {
    fn event(
        state: &mut Self,
        _: &ExtBackgroundEffectManagerV1,
        event: ext_background_effect_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_background_effect_manager_v1::Event::Capabilities { flags } = event {
            state.blur_supported =
                selandia_wayland::idle_and_effects::capabilities_support_blur(flags);
        }
    }
}

delegate_noop!(BlurRegistryState: wl_compositor::WlCompositor);
delegate_noop!(BlurRegistryState: wl_region::WlRegion);
delegate_noop!(BlurRegistryState: ExtBackgroundEffectSurfaceV1);

/// Foreign Wayland compositor blur manager bound to GTK4's active `GdkWaylandDisplay`.
pub struct WaylandBlurManager {
    conn: Connection,
    _event_queue: EventQueue<BlurRegistryState>,
    qh: QueueHandle<BlurRegistryState>,
    state: BlurRegistryState,
    /// GTK >= 4.22 (`GdkWaylandSurface`) binds `ext_background_effect_surface_v1` natively on
    /// every `wl_surface` at creation time; attaching a second object on the same `wl_surface`
    /// violates `ext_background_effect_manager_v1::error::background_effect_exists` (code 0).
    gdk_owns_surface_effect: bool,
    bound_surfaces: HashMap<usize, SurfaceBlurEffect>,
}

impl WaylandBlurManager {
    /// Discover `ext_background_effect_manager_v1` on the default `gdk4::Display` if running on Wayland.
    /// Gracefully returns `None` if headless, X11/Broadway, or if the compositor lacks the protocol.
    pub fn try_from_default_display() -> Option<Self> {
        let gdk_owns_surface_effect =
            (gtk4::major_version(), gtk4::minor_version()) >= (4, 22);
        if gdk_owns_surface_effect {
            return None;
        }

        let display = gdk4::Display::default()?;
        let disp_ptr: *mut gdk4::ffi::GdkDisplay = display.to_glib_none().0;
        if disp_ptr.is_null() {
            return None;
        }

        // SAFETY: `disp_ptr` is a valid GObject instance owned by `gdk4::Display`.
        let is_wayland = unsafe {
            g_type_check_instance_is_a(disp_ptr.cast::<c_void>(), gdk_wayland_display_get_type())
                != 0
        };
        if !is_wayland {
            return None;
        }

        // SAFETY: Verified `GdkWaylandDisplay` via `g_type_check_instance_is_a`.
        let wl_display_ptr = unsafe { gdk_wayland_display_get_wl_display(disp_ptr) };
        if wl_display_ptr.is_null() {
            return None;
        }

        // SAFETY: `wl_display_ptr` is GDK's live `struct wl_display *` which outlives all shell windows.
        let backend = unsafe { Backend::from_foreign_display(wl_display_ptr.cast()) };
        let conn = Connection::from_backend(backend);
        let mut event_queue = conn.new_event_queue();
        let qh = event_queue.handle();
        let mut state = BlurRegistryState {
            compositor: None,
            effect_mgr: None,
            blur_supported: false,
        };

        let _registry = conn.display().get_registry(&qh, ());
        // `roundtrip` on a dedicated `EventQueue` uses `wl_display_roundtrip_queue`, leaving GDK's queue intact.
        if event_queue.roundtrip(&mut state).is_err() {
            return None;
        }
        if state.effect_mgr.is_some() {
            let _ = event_queue.roundtrip(&mut state);
        }

        if !state.blur_supported || state.effect_mgr.is_none() || state.compositor.is_none() {
            return None;
        }

        Some(Self {
            conn,
            _event_queue: event_queue,
            qh,
            state,
            gdk_owns_surface_effect,
            bound_surfaces: HashMap::new(),
        })
    }

    fn commit_surface_blur(&self, surf_ptr: *mut gdk4::ffi::GdkSurface, wl_surf_ptr: *mut c_void) {
        if let Some(force_next_commit) = resolve_force_next_commit() {
            // SAFETY: `surf_ptr` is a verified `GdkWaylandSurface` and `force_next_commit` was
            // dynamically resolved from `libgtk-4.so`.
            unsafe {
                force_next_commit(surf_ptr);
            }
        } else {
            // GTK 4.12–4.16 fallback: commit the foreign `wl_surface` directly.
            // SAFETY: `wl_surf_ptr` is GDK's live `struct wl_surface *` proxy on `self.conn`.
            if let Ok(obj_id) = unsafe {
                ObjectId::from_ptr(wl_surface::WlSurface::interface(), wl_surf_ptr.cast())
            } && let Ok(wl_surf) = wl_surface::WlSurface::from_id(&self.conn, obj_id)
            {
                wl_surf.commit();
            }
        }
        let _ = self.conn.flush();
    }

    /// Whether the active Wayland compositor advertised `ext_background_effect_manager_v1` blur support.
    pub fn blur_supported(&self) -> bool {
        self.state.blur_supported
    }

    /// Update native compositor blur region on a realized GTK4 window according to `enabled`.
    pub fn sync_window_blur(&mut self, window: &gtk4::Window, enabled: bool) {
        if self.gdk_owns_surface_effect {
            return;
        }
        let Some(gdk_surf) = window.surface() else {
            return;
        };
        let surf_ptr: *mut gdk4::ffi::GdkSurface = gdk_surf.to_glib_none().0;
        if surf_ptr.is_null() {
            return;
        }

        // SAFETY: `surf_ptr` is a valid `GdkSurface` GObject instance.
        let is_wayland = unsafe {
            g_type_check_instance_is_a(surf_ptr.cast::<c_void>(), gdk_wayland_surface_get_type())
                != 0
        };
        if !is_wayland {
            return;
        }

        // SAFETY: Verified `GdkWaylandSurface`.
        let wl_surf_ptr = unsafe { gdk_wayland_surface_get_wl_surface(surf_ptr) };
        if wl_surf_ptr.is_null() {
            return;
        }

        let key = wl_surf_ptr as usize;
        if !enabled {
            if let Some(effect) = self.bound_surfaces.remove(&key) {
                effect.clear_blur_region();
                self.commit_surface_blur(surf_ptr, wl_surf_ptr);
            }
            return;
        }

        let (Some(mgr), Some(comp)) = (&self.state.effect_mgr, &self.state.compositor) else {
            return;
        };

        if !self.bound_surfaces.contains_key(&key) {
            // SAFETY: `wl_surf_ptr` is GDK's live `struct wl_surface *` proxy on `self.conn`.
            let Ok(obj_id) = (unsafe {
                ObjectId::from_ptr(wl_surface::WlSurface::interface(), wl_surf_ptr.cast())
            }) else {
                return;
            };
            let Ok(wl_surf) = wl_surface::WlSurface::from_id(&self.conn, obj_id) else {
                return;
            };
            let effect = SurfaceBlurEffect::bind(mgr, &wl_surf, &self.qh);
            self.bound_surfaces.insert(key, effect);
        }

        let w = gdk_surf.width().max(window.width()).max(1);
        let h = gdk_surf.height().max(window.height()).max(1);
        if let Some(effect) = self.bound_surfaces.get(&key) {
            effect.set_blur_region(
                comp,
                &self.qh,
                &[BlurRegionRect {
                    x: 0,
                    y: 0,
                    width: w,
                    height: h,
                }],
            );
            self.commit_surface_blur(surf_ptr, wl_surf_ptr);
        }
    }

    /// Release any bound blur surface associated with `window` when unmapping.
    pub fn release_window_blur(&mut self, window: &gtk4::Window) {
        let Some(gdk_surf) = window.surface() else {
            return;
        };
        let surf_ptr: *mut gdk4::ffi::GdkSurface = gdk_surf.to_glib_none().0;
        if surf_ptr.is_null() {
            return;
        }
        // SAFETY: `surf_ptr` is a valid `GdkSurface` GObject instance.
        let is_wayland = unsafe {
            g_type_check_instance_is_a(surf_ptr.cast::<c_void>(), gdk_wayland_surface_get_type())
                != 0
        };
        if !is_wayland {
            return;
        }
        // SAFETY: Verified `GdkWaylandSurface`.
        let wl_surf_ptr = unsafe { gdk_wayland_surface_get_wl_surface(surf_ptr) };
        if !wl_surf_ptr.is_null() {
            self.bound_surfaces.remove(&(wl_surf_ptr as usize));
            let _ = self.conn.flush();
        }
    }
}
