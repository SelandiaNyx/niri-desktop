//! Observe compositor coordinates without keeping hidden layer roles alive.
//!
//! A wl_output mode is measured in physical pixels. On fractional and rotated
//! monitors its axes can differ from layer-shell and pointer coordinates.
//! XDG output is optional. If unavailable the visible background configure
//! remains authoritative, and drawing always uses real surface scale events.

use std::collections::HashMap;

use niridesk_protocol::stage::StageOutputInfo;
use niridesk_wayland::official::zxdg_output_v1::{
    zxdg_output_manager_v1::ZxdgOutputManagerV1,
    zxdg_output_v1::{self, ZxdgOutputV1},
};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, delegate_noop, protocol::wl_output,
};

use super::state::{MAX_LOGICAL_SURFACE_DIM, StageWaylandState, clamp_fractional_scale_120};

delegate_noop!(StageWaylandState: ignore ZxdgOutputManagerV1);

#[derive(Default)]
pub(super) struct LogicalOutputs {
    pub(super) manager: Option<(u32, ZxdgOutputManagerV1)>,
    proxies: HashMap<u32, ZxdgOutputV1>,
    pub(super) modes: HashMap<u32, (i32, i32)>,
    sizes: HashMap<u32, (i32, i32)>,
}

impl LogicalOutputs {
    pub(super) fn attach(
        &mut self,
        reg: u32,
        output: &wl_output::WlOutput,
        qh: &QueueHandle<StageWaylandState>,
    ) {
        if let Some((_, manager)) = &self.manager {
            self.proxies
                .entry(reg)
                .or_insert_with(|| manager.get_xdg_output(output, qh, reg));
        }
    }

    pub(super) fn remove(&mut self, reg: u32) {
        if self.manager.as_ref().is_some_and(|(id, _)| *id == reg)
            && let Some((_, manager)) = self.manager.take()
        {
            // The protocol keeps already created child objects alive.
            manager.destroy();
        }
        if let Some(proxy) = self.proxies.remove(&reg) {
            proxy.destroy();
        }
        self.modes.remove(&reg);
        self.sizes.remove(&reg);
    }

    fn inactive_scale(&self, reg: u32) -> Option<u32> {
        // An unmapped output cannot receive a surface scale. Only annotate
        // IPC diagnostics when both axes agree to within a rounded pixel.
        // Never use this estimate for a viewport, EGL or buffer_scale.
        let &(w, h) = self.modes.get(&reg)?;
        let &(lw, lh) = self.sizes.get(&reg)?;
        if [w, h, lw, lh].iter().any(|&v| v <= 0) {
            return None;
        }
        let (long, short) = (i64::from(w.max(h)), i64::from(w.min(h)));
        let (major, minor) = (i64::from(lw.max(lh)), i64::from(lw.min(lh)));
        let units = (long * 120 + major / 2) / major;
        let scale = u32::try_from(units).ok()?;
        if scale != clamp_fractional_scale_120(scale)
            || (short * 120 - minor * units).abs() > units + minor / 2
        {
            return None;
        }
        Some(scale)
    }
}

impl StageWaylandState {
    /// Call after all layer roles and feedback objects retire. Release XDG
    /// descriptions before wl_output, including removals still in this batch.
    pub(in crate::wayland_host) fn release_outputs(&mut self) {
        let outputs = &mut self.logical_outputs;
        for (_, proxy) in outputs.proxies.drain() {
            proxy.destroy();
        }
        if let Some((_, manager)) = outputs.manager.take() {
            manager.destroy();
        }
        for handle in self
            .retired_outputs
            .drain(..)
            .chain(self.outputs.drain(..).map(|(_, h)| h))
        {
            super::super::multi_output::release_wl_output_if_supported(&handle);
        }
    }

    pub(in crate::wayland_host) fn describe_outputs(&self) -> (u32, Vec<StageOutputInfo>) {
        let mut scale = self.fractional_scale_120;
        let mut outputs = self.output_manager.snapshot_infos();
        for out in &mut outputs {
            let reg = out.registry_name;
            let primary = self.bound_output == Some(reg);
            if !(self.rail_views.contains_key(&reg)
                || (primary && self.bg_configured)
                || self.secondary_bg_configured.contains_key(&reg))
                && let Some(hint) = self.logical_outputs.inactive_scale(reg)
            {
                out.scale_120 = hint;
                if primary {
                    scale = hint;
                }
            }
        }
        (scale, outputs)
    }
}

impl Dispatch<ZxdgOutputV1, u32> for StageWaylandState {
    fn event(
        state: &mut Self,
        source: &ZxdgOutputV1,
        event: zxdg_output_v1::Event,
        &reg: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if !source.is_alive() || state.logical_outputs.proxies.get(&reg) != Some(source) {
            return;
        }
        let Some(meta) = state.output_manager.get(reg) else {
            return;
        };
        match event {
            zxdg_output_v1::Event::LogicalSize { width, height } if width > 0 && height > 0 => {
                let size = (
                    width.min(MAX_LOGICAL_SURFACE_DIM),
                    height.min(MAX_LOGICAL_SURFACE_DIM),
                );
                state.logical_outputs.sizes.insert(reg, size);
                state
                    .output_manager
                    .configure_background(reg, size.0, size.1);
                if state.bound_output == Some(reg) && !state.bg_configured {
                    (state.bg_logical_w, state.bg_logical_h) = size;
                }
                state.outputs_changed = true;
            }
            zxdg_output_v1::Event::Name { name } if meta.connector_name.is_none() => {
                state.output_manager.update_name(reg, name);
                state.outputs_changed = true;
            }
            zxdg_output_v1::Event::Description { description } if meta.description.is_none() => {
                state.output_manager.update_description(reg, description);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_rotation_and_rounding_do_not_override_live_surface_scale() {
        let mut state = StageWaylandState::new();
        state.output_manager.register_output(1);
        state.activate_primary(Some(1), None);
        state.logical_outputs.modes.insert(1, (1600, 900));
        state.logical_outputs.sizes.insert(1, (600, 1066));
        let (primary, info) = state.describe_outputs();
        assert_eq!((primary, info[0].scale_120), (180, 180));
        assert_eq!(state.fractional_scale_120, 120);
        state.bg_configured = true;
        assert_eq!(state.describe_outputs().0, 120);
        state.bg_configured = false;
        state.logical_outputs.sizes.insert(1, (530, 1066));
        assert_eq!(state.describe_outputs().0, 120);
        state.logical_outputs.remove(1);
        assert!(state.logical_outputs.sizes.is_empty() && state.logical_outputs.modes.is_empty());
    }
}
