//! Foreign `wl_display` / `wl_surface` bridge for `ext_background_effect_manager_v1` blur:
//!
//! - **What this module owns**: Dedicated `wayland_client::EventQueue` discovery for
//!   `wl_compositor` and `ext_background_effect_manager_v1`, plus `WaylandBlurManager` binding,
//!   committing, updating, and releasing `niridesk_wayland::SurfaceBlurEffect` handles on GTK4
//!   layer surfaces.
//! - **Explicitly does NOT own**: Click-through input regions (`input_region.rs`), raw FFI symbol
//!   declarations (`ffi.rs`), or GL DMA-BUF reclamation (`gl_reclaim.rs`).
//! - **Safety & degradation invariants**: Yields `None` on GTK >= 4.22 (where `GdkWaylandSurface`
//!   natively owns `ext_background_effect_surface_v1`), headless, X11/Broadway, or compositors
//!   without blur capability; validates GObject types before reading foreign Wayland pointers and
//!   uses a dedicated `EventQueue` so GDK's own Wayland queue remains undisturbed.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::rc::{Rc, Weak};

use gdk4::prelude::*;
use glib::translate::ToGlibPtr;
use gtk4::prelude::*;
use niridesk_wayland::official::ext_background_effect_v1::{
    ext_background_effect_manager_v1::{self, ExtBackgroundEffectManagerV1},
    ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1,
};
use niridesk_wayland::wayland_client::backend::{Backend, ObjectId};
use niridesk_wayland::wayland_client::protocol::{
    wl_compositor, wl_region, wl_registry, wl_surface,
};
use niridesk_wayland::wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, delegate_noop,
};
use niridesk_wayland::{BlurRegionRect, SurfaceBlurEffect};

use super::ffi::{
    g_type_check_instance_is_a, gdk_wayland_display_get_type, gdk_wayland_display_get_wl_display,
    gdk_wayland_surface_get_type, gdk_wayland_surface_get_wl_surface, resolve_force_next_commit,
};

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
                niridesk_wayland::idle_and_effects::capabilities_support_blur(flags);
        }
    }
}

delegate_noop!(BlurRegistryState: wl_compositor::WlCompositor);
delegate_noop!(BlurRegistryState: wl_region::WlRegion);
delegate_noop!(BlurRegistryState: ExtBackgroundEffectSurfaceV1);

/// Compute the full-surface compositor blur rectangle from GDK surface and GTK window dimensions.
///
/// Selects the larger extent along each axis and clamps degenerate or negative sizes to at least
/// `1×1` so `wl_region::add` never receives empty or negative bounds.
pub(crate) fn compute_blur_region_rect(
    surf_w: i32,
    surf_h: i32,
    win_w: i32,
    win_h: i32,
) -> BlurRegionRect {
    BlurRegionRect {
        x: 0,
        y: 0,
        width: surf_w.max(win_w).max(1),
        height: surf_h.max(win_h).max(1),
    }
}

struct BlurSharedState {
    conn: Connection,
    bound_surfaces: HashMap<usize, SurfaceBlurEffect>,
}

thread_local! {
    static ACTIVE_BLUR_STATE: RefCell<Option<Weak<RefCell<BlurSharedState>>>> =
        const { RefCell::new(None) };
}

fn wayland_surface_ptrs(
    window: &gtk4::Window,
) -> Option<(gdk4::Surface, *mut gdk4::ffi::GdkSurface, *mut c_void)> {
    let gdk_surf = window.surface()?;
    let surf_ptr: *mut gdk4::ffi::GdkSurface = gdk_surf.to_glib_none().0;
    if surf_ptr.is_null() {
        return None;
    }
    // SAFETY: `surf_ptr` is a valid `GdkSurface` GObject instance kept alive by `gdk_surf`.
    let is_wayland = unsafe {
        g_type_check_instance_is_a(surf_ptr.cast::<c_void>(), gdk_wayland_surface_get_type()) != 0
    };
    if !is_wayland {
        return None;
    }
    // SAFETY: Verified `GdkWaylandSurface`.
    let wl_surf_ptr = unsafe { gdk_wayland_surface_get_wl_surface(surf_ptr) };
    if wl_surf_ptr.is_null() {
        return None;
    }
    Some((gdk_surf, surf_ptr, wl_surf_ptr))
}

/// Foreign Wayland compositor blur manager bound to GTK4's active `GdkWaylandDisplay`.
pub struct WaylandBlurManager {
    _event_queue: EventQueue<BlurRegistryState>,
    qh: QueueHandle<BlurRegistryState>,
    state: BlurRegistryState,
    /// GTK >= 4.22 (`GdkWaylandSurface`) binds `ext_background_effect_surface_v1` natively on
    /// every `wl_surface` at creation time; attaching a second object on the same `wl_surface`
    /// violates `ext_background_effect_manager_v1::error::background_effect_exists` (code 0).
    gdk_owns_surface_effect: bool,
    shared: Rc<RefCell<BlurSharedState>>,
}

impl Drop for WaylandBlurManager {
    fn drop(&mut self) {
        let self_rc = &self.shared;
        let _ = ACTIVE_BLUR_STATE.try_with(|slot| {
            let mut active = slot.borrow_mut();
            if active
                .as_ref()
                .and_then(Weak::upgrade)
                .is_some_and(|cur| Rc::ptr_eq(&cur, self_rc))
            {
                *active = None;
            }
        });
    }
}

impl WaylandBlurManager {
    /// Discover `ext_background_effect_manager_v1` on the default `gdk4::Display` if running on Wayland.
    /// Gracefully returns `None` if headless, X11/Broadway, or if the compositor lacks the protocol.
    pub fn try_from_default_display() -> Option<Self> {
        let gdk_owns_surface_effect = (gtk4::major_version(), gtk4::minor_version()) >= (4, 22);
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

        let shared = Rc::new(RefCell::new(BlurSharedState {
            conn,
            bound_surfaces: HashMap::new(),
        }));
        let weak_shared = Rc::downgrade(&shared);
        let _ = ACTIVE_BLUR_STATE.try_with(|slot| {
            *slot.borrow_mut() = Some(weak_shared);
        });
        Some(Self {
            _event_queue: event_queue,
            qh,
            state,
            gdk_owns_surface_effect,
            shared,
        })
    }

    fn commit_surface_blur(
        conn: &Connection,
        surf_ptr: *mut gdk4::ffi::GdkSurface,
        wl_surf_ptr: *mut c_void,
    ) {
        if let Some(force_next_commit) = resolve_force_next_commit() {
            // SAFETY: `surf_ptr` is a verified `GdkWaylandSurface` and `force_next_commit` was
            // dynamically resolved from `libgtk-4.so`.
            unsafe {
                force_next_commit(surf_ptr);
            }
        } else {
            // GTK 4.12–4.16 fallback: commit the foreign `wl_surface` directly.
            // SAFETY: `wl_surf_ptr` is GDK's live `struct wl_surface *` proxy on `conn`.
            if let Ok(obj_id) = unsafe {
                ObjectId::from_ptr(wl_surface::WlSurface::interface(), wl_surf_ptr.cast())
            } && let Ok(wl_surf) = wl_surface::WlSurface::from_id(conn, obj_id)
            {
                wl_surf.commit();
            }
        }
    }

    /// Flush queued foreign Wayland blur protocol requests once after a batch update.
    pub fn flush(&self) {
        let _ = self.shared.borrow().conn.flush();
    }

    /// Synchronously release any bound `ext_background_effect_surface_v1` handle for `window`
    /// via the active main-thread [`WaylandBlurManager`] (if any), flushing the destroy request
    /// before `WidgetExt::unrealize` destroys the underlying `wl_surface`.
    ///
    /// Instant no-op on GTK >= 4.22, headless, X11, or when `window` has no bound blur surface.
    pub fn release_window_blur_if_bound(window: &gtk4::Window) {
        let Some((_gdk_surf, _surf_ptr, wl_surf_ptr)) = wayland_surface_ptrs(window) else {
            return;
        };
        let key = wl_surf_ptr as usize;
        let _ = ACTIVE_BLUR_STATE.try_with(|slot| {
            let Some(shared) = slot.borrow().as_ref().and_then(Weak::upgrade) else {
                return;
            };
            if let Ok(mut inner) = shared.try_borrow_mut()
                && inner.bound_surfaces.remove(&key).is_some()
            {
                let _ = inner.conn.flush();
            }
        });
    }

    /// Whether the active Wayland compositor advertised `ext_background_effect_manager_v1` blur support.
    pub fn blur_supported(&self) -> bool {
        self.state.blur_supported
    }

    /// Update native compositor blur region on a realized GTK4 window without flushing the
    /// Wayland connection. Returns `true` when protocol requests were enqueued and [`Self::flush`]
    /// should be called after the batch finishes.
    pub fn sync_window_blur_no_flush(&mut self, window: &gtk4::Window, enabled: bool) -> bool {
        if self.gdk_owns_surface_effect {
            return false;
        }
        let Some((gdk_surf, surf_ptr, wl_surf_ptr)) = wayland_surface_ptrs(window) else {
            return false;
        };

        let key = wl_surf_ptr as usize;
        let mut inner = self.shared.borrow_mut();
        if !enabled {
            if let Some(effect) = inner.bound_surfaces.remove(&key) {
                effect.clear_blur_region();
                Self::commit_surface_blur(&inner.conn, surf_ptr, wl_surf_ptr);
                return true;
            }
            return false;
        }

        let (Some(mgr), Some(comp)) = (&self.state.effect_mgr, &self.state.compositor) else {
            return false;
        };

        if !inner.bound_surfaces.contains_key(&key) {
            // SAFETY: `wl_surf_ptr` is GDK's live `struct wl_surface *` proxy on `inner.conn`.
            let Ok(obj_id) = (unsafe {
                ObjectId::from_ptr(wl_surface::WlSurface::interface(), wl_surf_ptr.cast())
            }) else {
                return false;
            };
            let Ok(wl_surf) = wl_surface::WlSurface::from_id(&inner.conn, obj_id) else {
                return false;
            };
            let effect = SurfaceBlurEffect::bind(mgr, &wl_surf, &self.qh);
            inner.bound_surfaces.insert(key, effect);
        }

        let rect = compute_blur_region_rect(
            gdk_surf.width(),
            gdk_surf.height(),
            window.width(),
            window.height(),
        );
        if let Some(effect) = inner.bound_surfaces.get(&key) {
            effect.set_blur_region(comp, &self.qh, &[rect]);
            Self::commit_surface_blur(&inner.conn, surf_ptr, wl_surf_ptr);
            return true;
        }
        false
    }

    /// Update native compositor blur region on a realized GTK4 window according to `enabled`,
    /// flushing the Wayland connection immediately when protocol requests were queued.
    pub fn sync_window_blur(&mut self, window: &gtk4::Window, enabled: bool) {
        if self.sync_window_blur_no_flush(window, enabled) {
            self.flush();
        }
    }

    /// Release any bound blur surface associated with `window` when unmapping without flushing
    /// the Wayland connection. Returns `true` when a bound blur handle was removed.
    pub fn release_window_blur_no_flush(&mut self, window: &gtk4::Window) -> bool {
        let Some((_gdk_surf, _surf_ptr, wl_surf_ptr)) = wayland_surface_ptrs(window) else {
            return false;
        };
        self.shared
            .borrow_mut()
            .bound_surfaces
            .remove(&(wl_surf_ptr as usize))
            .is_some()
    }

    /// Release any bound blur surface associated with `window` when unmapping, flushing the
    /// Wayland connection immediately when a bound blur handle was removed.
    pub fn release_window_blur(&mut self, window: &gtk4::Window) {
        if self.release_window_blur_no_flush(window) {
            self.flush();
        }
    }
}
