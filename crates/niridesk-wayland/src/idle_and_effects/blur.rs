//! Compositor background blur region helper (`ext_background_effect_manager_v1`).
//!
//! Provides `BlurRegionRect`, RAII `SurfaceBlurEffect`, `capabilities_support_blur`, and the
//! standalone `probe_compositor_blur_support` check. Does NOT own idle notification or gamma LUTs.

use wayland_client::protocol::{wl_compositor, wl_region, wl_registry, wl_surface};
use wayland_client::{Connection, Dispatch, QueueHandle, WEnum};

use crate::official::ext_background_effect_v1::{
    ext_background_effect_manager_v1::{self, Capability as BgCapability, ExtBackgroundEffectManagerV1},
    ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1,
};

use super::EffectsError;

/// Logical surface rectangle `(x, y, width, height)` for compositor background blur.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlurRegionRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// Per-surface RAII handle managing `ext_background_effect_surface_v1::set_blur_region`.
pub struct SurfaceBlurEffect {
    effect_surface: ExtBackgroundEffectSurfaceV1,
}

impl SurfaceBlurEffect {
    /// Bind a new `ExtBackgroundEffectSurfaceV1` to `wl_surface`.
    pub fn bind<S>(
        manager: &ExtBackgroundEffectManagerV1,
        wl_surface: &wl_surface::WlSurface,
        qh: &QueueHandle<S>,
    ) -> Self
    where
        S: Dispatch<ExtBackgroundEffectSurfaceV1, ()> + 'static,
    {
        let effect_surface = manager.get_background_effect(wl_surface, qh, ());
        Self { effect_surface }
    }

    /// Apply a compositor blur region composed of `rects` (caller commits the parent `wl_surface`).
    pub fn set_blur_region<S>(
        &self,
        compositor: &wl_compositor::WlCompositor,
        qh: &QueueHandle<S>,
        rects: &[BlurRegionRect],
    ) where
        S: Dispatch<wl_region::WlRegion, ()> + 'static,
    {
        if rects.is_empty() {
            self.effect_surface.set_blur_region(None);
            return;
        }
        let region = compositor.create_region(qh, ());
        for r in rects {
            if r.width > 0 && r.height > 0 {
                region.add(r.x, r.y, r.width, r.height);
            }
        }
        self.effect_surface.set_blur_region(Some(&region));
        // Wayland latches the region copy immediately on `set_blur_region`, so destroying the
        // temporary `wl_region` proxy avoids leaking server-side region objects.
        region.destroy();
    }

    /// Remove background blur from the surface (`set_blur_region(None)`).
    pub fn clear_blur_region(&self) {
        self.effect_surface.set_blur_region(None);
    }
}

impl Drop for SurfaceBlurEffect {
    fn drop(&mut self) {
        self.effect_surface.destroy();
    }
}

/// Helper parsing `ext_background_effect_manager_v1::Event::Capabilities` bitflags.
pub fn capabilities_support_blur(flags: WEnum<BgCapability>) -> bool {
    match flags {
        WEnum::Value(bits) => bits.contains(BgCapability::Blur),
        WEnum::Unknown(raw) => (raw & 1) != 0,
    }
}

/// Standalone probe checking whether the live compositor advertises `ext_background_effect_manager_v1` blur.
pub fn probe_compositor_blur_support() -> Result<bool, EffectsError> {
    struct ProbeState {
        mgr: Option<ExtBackgroundEffectManagerV1>,
        blur_supported: bool,
    }
    impl Dispatch<wl_registry::WlRegistry, ()> for ProbeState {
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
                && interface == "ext_background_effect_manager_v1"
                && state.mgr.is_none()
            {
                state.mgr = Some(registry.bind::<ExtBackgroundEffectManagerV1, _, _>(
                    name,
                    version.min(1),
                    qh,
                    (),
                ));
            }
        }
    }
    impl Dispatch<ExtBackgroundEffectManagerV1, ()> for ProbeState {
        fn event(
            state: &mut Self,
            _: &ExtBackgroundEffectManagerV1,
            event: ext_background_effect_manager_v1::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let ext_background_effect_manager_v1::Event::Capabilities { flags } = event {
                state.blur_supported = capabilities_support_blur(flags);
            }
        }
    }

    let conn = Connection::connect_to_env()?;
    let mut eq = conn.new_event_queue();
    let qh = eq.handle();
    let mut state = ProbeState {
        mgr: None,
        blur_supported: false,
    };
    let _reg = conn.display().get_registry(&qh, ());
    eq.roundtrip(&mut state)?;
    if state.mgr.is_some() {
        eq.roundtrip(&mut state)?;
    }
    if let Some(mgr) = state.mgr.take() {
        mgr.destroy();
        let _ = conn.flush();
    }
    Ok(state.blur_supported)
}
