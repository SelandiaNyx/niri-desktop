//! Per-output secondary Wayland surface host (`Layer::Background` + optional `Layer::Top` rail)
//! driven by [`crate::output_manager::OutputManager`] (`v0.4.0`).
//!
//! # Key Guarantees
//! - Allocates **0** extra surfaces on single-output compositors and caps per-kind secondary
//!   surfaces at [`geometry::MAX_SECONDARY_OUTPUTS`].
//! - Reconciles cleanly on `wl_output` hotplug or `StageRequest::SetOutputPolicy`, releasing
//!   orphaned `wl_output` proxies once when removed from the registry and bound at version `>= 3`.
//! - Destroys every EGL window surface strictly BEFORE `StageEglContext` drops, and every
//!   Wayland proxy strictly BEFORE `Connection` drops.
//!
//! # Module Layout
//! - `geometry`: Pure bounds, clamping, non-finite float guards, Bidi sanitization, version checks.
//! - `slots`: `SecondarySlot` Wayland/EGL construction, destruction, and guarded `wl_output::release`.
//! - `render`: Event-driven secondary background and optical rail EGL rendering paths.
//! - `tests`: Unit tests for configure gates, scaling, hardening guards, and Bidi sanitization.

mod geometry;
mod render;
mod slots;

#[cfg(test)]
mod tests;

use std::collections::HashMap;

use niridesk_design::ResolvedTheme;
use wayland_client::QueueHandle;
use wayland_client::protocol::{wl_compositor, wl_output};

use crate::cli::StageEdge;
use crate::egl_device::StageEglContext;
use crate::ffi::text_atlas::TextAtlas;
use crate::gpu_pipeline::StageGpuPipeline;
use crate::rail::StageRailController;

use super::dispatch::StageWaylandState;
use geometry::{MAX_SECONDARY_OUTPUTS, cap_target_additions, format_output_log_label};
use render::{render_secondary_backgrounds, render_secondary_rails};
use slots::{
    SecondarySlot, create_secondary_bg_slot, create_secondary_rail_slot,
    release_wl_output_if_supported,
};

#[cfg(test)]
use geometry::{initial_secondary_rail_phys_size, should_render_secondary_surface};
pub(in crate::wayland_host) use geometry::{clamp_scale_120, safe_phys_size, safe_u32_size};

/// Manages secondary per-output `Layer::Background` and `Layer::Top` surfaces beyond primary.
#[derive(Default)]
pub(super) struct SecondaryOutputHost {
    bgs: HashMap<u32, SecondarySlot>,
    rails: HashMap<u32, SecondarySlot>,
    output_handles: HashMap<u32, wl_output::WlOutput>,
}

impl SecondaryOutputHost {
    pub(super) fn new() -> Self {
        Self::default()
    }

    /// Return `true` when at least one secondary background or rail surface is active.
    pub(super) fn has_secondary_surfaces(&self) -> bool {
        !self.bgs.is_empty() || !self.rails.is_empty()
    }

    /// Reconcile secondary surfaces against `state.output_manager`. Returns `true` if any surface
    /// was added or removed.
    // Explicit borrow-split across Wayland state, compositor, EGL, and rail config avoids bundling refs.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn reconcile(
        &mut self,
        state: &mut StageWaylandState,
        compositor: &wl_compositor::WlCompositor,
        qh: &QueueHandle<StageWaylandState>,
        egl: &StageEglContext,
        edge: StageEdge,
        enable_rails: bool,
        rail_width_px: i32,
        margin_px: i32,
    ) -> bool {
        let mut changed = false;

        // First tear down any secondary surfaces explicitly closed by the compositor.
        for reg in state.secondary_bg_closed.drain() {
            if let Some(mut slot) = self.bgs.remove(&reg) {
                slot.drop_egl();
                slot.destroy_wayland();
                changed = true;
            }
            state.secondary_bg_configured.remove(&reg);
            state.secondary_bg_sizes.remove(&reg);
        }
        for reg in state.secondary_rail_closed.drain() {
            if let Some(mut slot) = self.rails.remove(&reg) {
                slot.drop_egl();
                slot.destroy_wayland();
                changed = true;
            }
            state.secondary_rail_configured.remove(&reg);
            state.secondary_rail_sizes.remove(&reg);
        }

        let primary_reg = state.output_manager.primary_registry_name();
        let active_bg: Vec<u32> = self.bgs.keys().copied().collect();
        let active_rail: Vec<u32> = self.rails.keys().copied().collect();
        let plan = state
            .output_manager
            .reconcile_secondary_surfaces(primary_reg, &active_bg, &active_rail);

        for reg in plan.bg_to_remove {
            if let Some(mut slot) = self.bgs.remove(&reg) {
                slot.drop_egl();
                slot.destroy_wayland();
                changed = true;
            }
            state.secondary_bg_configured.remove(&reg);
            state.secondary_bg_sizes.remove(&reg);
        }
        for reg in plan.rail_to_remove {
            if let Some(mut slot) = self.rails.remove(&reg) {
                slot.drop_egl();
                slot.destroy_wayland();
                changed = true;
            }
            state.secondary_rail_configured.remove(&reg);
            state.secondary_rail_sizes.remove(&reg);
        }
        if !enable_rails && !self.rails.is_empty() {
            for (reg, mut slot) in self.rails.drain() {
                slot.drop_egl();
                slot.destroy_wayland();
                state.secondary_rail_configured.remove(&reg);
                state.secondary_rail_sizes.remove(&reg);
                changed = true;
            }
        }

        self.release_orphaned_outputs(state);

        let Some(layer_shell) = state.layer_shell.clone() else {
            return changed;
        };

        let bg_budget = cap_target_additions(self.bgs.len(), MAX_SECONDARY_OUTPUTS);
        let bg_targets: Vec<(u32, wl_output::WlOutput)> = plan
            .bg_to_add
            .into_iter()
            .filter_map(|reg| {
                state
                    .outputs
                    .iter()
                    .find(|(n, _)| *n == reg)
                    .map(|(_, o)| (reg, o.clone()))
            })
            .collect();
        if bg_targets.len() > bg_budget {
            tracing::warn!(
                cap = MAX_SECONDARY_OUTPUTS,
                requested = bg_targets.len(),
                allowed = bg_budget,
                "capping secondary background surfaces"
            );
        }
        for (reg, wl_out) in bg_targets.into_iter().take(bg_budget) {
            match create_secondary_bg_slot(state, compositor, &layer_shell, qh, &wl_out, reg, egl) {
                Ok(slot) => {
                    state.secondary_bg_configured.insert(reg, false);
                    self.output_handles.entry(reg).or_insert(wl_out);
                    self.bgs.insert(reg, slot);
                    changed = true;
                }
                Err(err) => {
                    let label = format_output_log_label(state, reg);
                    tracing::warn!(reg, output = %label, error = %err, "failed creating secondary bg surface");
                }
            }
        }
        if enable_rails {
            let rail_budget = cap_target_additions(self.rails.len(), MAX_SECONDARY_OUTPUTS);
            let rail_targets: Vec<(u32, wl_output::WlOutput)> = plan
                .rail_to_add
                .into_iter()
                .filter_map(|reg| {
                    state
                        .outputs
                        .iter()
                        .find(|(n, _)| *n == reg)
                        .map(|(_, o)| (reg, o.clone()))
                })
                .collect();
            if rail_targets.len() > rail_budget {
                tracing::warn!(
                    cap = MAX_SECONDARY_OUTPUTS,
                    requested = rail_targets.len(),
                    allowed = rail_budget,
                    "capping secondary rail surfaces"
                );
            }
            for (reg, wl_out) in rail_targets.into_iter().take(rail_budget) {
                match create_secondary_rail_slot(
                    state,
                    compositor,
                    &layer_shell,
                    qh,
                    &wl_out,
                    reg,
                    edge,
                    rail_width_px,
                    margin_px,
                    egl,
                ) {
                    Ok(slot) => {
                        state.secondary_rail_configured.insert(reg, false);
                        self.output_handles.entry(reg).or_insert(wl_out);
                        self.rails.insert(reg, slot);
                        changed = true;
                    }
                    Err(err) => {
                        let label = format_output_log_label(state, reg);
                        tracing::warn!(reg, output = %label, error = %err, "failed creating secondary rail surface");
                    }
                }
            }
        }
        changed
    }

    /// Re-render active secondary wallpaper surfaces using each output's own scale & dimensions.
    pub(super) fn render_backgrounds(
        &mut self,
        state: &StageWaylandState,
        egl: &StageEglContext,
        pipeline: &StageGpuPipeline,
        theme: &ResolvedTheme,
        wallpaper_visible: bool,
    ) {
        render_secondary_backgrounds(&mut self.bgs, state, egl, pipeline, theme, wallpaper_visible);
    }

    /// Re-render active secondary optical rail surfaces using each output's own scale & dimensions.
    // Explicit borrow-split across renderer/controller/theme/per-frame FFT state mirrors `render_secondary_rails`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_rails(
        &mut self,
        state: &StageWaylandState,
        compositor: &wl_compositor::WlCompositor,
        qh: &QueueHandle<StageWaylandState>,
        egl: &StageEglContext,
        pipeline: &mut StageGpuPipeline,
        rail_ctrl: &mut StageRailController,
        text_atlas: &mut TextAtlas,
        theme: &ResolvedTheme,
        edge: StageEdge,
        adaptive_fade: f32,
        fft32: &[f32; 32],
    ) {
        render_secondary_rails(
            &mut self.rails,
            state,
            compositor,
            qh,
            egl,
            pipeline,
            rail_ctrl,
            text_atlas,
            theme,
            edge,
            adaptive_fade,
            fft32,
        );
    }

    /// Drop every secondary EGL window surface before tearing down `StageEglContext`.
    pub(super) fn destroy_egl_surfaces(&mut self) {
        for slot in self.rails.values_mut() {
            slot.drop_egl();
        }
        for slot in self.bgs.values_mut() {
            slot.drop_egl();
        }
    }

    /// Destroy every secondary Wayland proxy before disconnecting the Wayland connection.
    pub(super) fn destroy_wayland_objects(&mut self) {
        for (_, slot) in self.rails.drain() {
            slot.destroy_wayland();
        }
        for (_, slot) in self.bgs.drain() {
            slot.destroy_wayland();
        }
        // Do not call `wl_output::release` here; `destroy_session_objects` owns shutdown teardown.
        self.output_handles.clear();
    }

    /// Release `wl_output` proxies (once, when version >= 3) only after both secondary slots for
    /// `reg` are gone AND `wl_registry::GlobalRemove` has already removed `reg` from `state.outputs`.
    fn release_orphaned_outputs(&mut self, state: &StageWaylandState) {
        let orphaned: Vec<u32> = self
            .output_handles
            .keys()
            .copied()
            .filter(|reg| !self.bgs.contains_key(reg) && !self.rails.contains_key(reg))
            .collect();
        for reg in orphaned {
            if let Some(wl_out) = self.output_handles.remove(&reg)
                && !state.outputs.iter().any(|(n, _)| *n == reg)
            {
                release_wl_output_if_supported(&wl_out);
            }
        }
    }
}
