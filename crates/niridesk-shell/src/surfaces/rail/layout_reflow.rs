//! `Spatial Rail` 4-Way `DockEdge` & `RailStyle` Geometry / Orientation Reflow Engine.
//!
//! ## What This Module Owns
//! - `RailCellDims` & `RailGeometry` dimension calculations locked to `rail_width_px` (`44`/`48`/`52`px).
//! - `LayoutReflowController` + `RailReflowTargets`: atomic 4-edge (`Left` / `Right` / `Top` / `Bottom`)
//!   and dual-architecture (`RailStyle::FloatingIslands` vs `RailStyle::UnifiedSpine`) reflow,
//!   delegating multi-island Layer-Shell anchoring and zero-duplication reparenting to
//!   [`RailIslandHost`], plus `25ms` slider debounce while flipping edges/styles immediately.
//!
//! ## What This Module Does NOT Own
//! - Child item content rebuilds (`workspaces`, `running_apps`, `sni_tray_ui`), clock text updates
//!   (`status_pills`), or theme stylesheet generation (`niridesk-design`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::CornerProfile;
use niridesk_ipc::{DockEdge, RailStyle, UiLocale};

use super::islands::RailIslandHost;
use super::status_pills::render_recording_pill;
use super::telemetry::MonitorCell;
use crate::state::ShellModel;

#[derive(Clone, Copy, PartialEq, Eq)]
struct RailGeometry {
    edge: DockEdge,
    style: RailStyle,
    show_telemetry: bool,
    rail_w: i32,
    inset: i32,
    island_gap: i32,
    gap: i32,
}

/// Exact rail widget dimensions derived from `rail_width_px` so vertical orientation never
/// overflows `44`/`48`/`52`px and horizontal rail height stays locked to `rail_w`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RailCellDims {
    pub cell_dim: i32,
    pub pod_btn_dim: i32,
    pub compact_record_dim: i32,
}

impl RailCellDims {
    pub(crate) fn for_rail(rail_w: i32) -> Self {
        let clamped_w = rail_w.clamp(36, 72);
        Self {
            cell_dim: (clamped_w - 10).clamp(30, 42),
            pod_btn_dim: (clamped_w - 14).clamp(26, 38),
            compact_record_dim: (clamped_w - 12).clamp(28, 40),
        }
    }
}

/// Cloned GTK widget handles mutated together whenever `DockEdge`, `RailStyle`, `rail_width_px`,
/// or `gap` updates.
#[derive(Clone)]
pub(super) struct RailReflowTargets {
    pub host: RailIslandHost,
    pub brand_btn: gtk4::Button,
    pub start_divider: gtk4::Box,
    pub workspaces_box: gtk4::Box,
    pub running_apps_box: gtk4::Box,
    pub clock_btn: gtk4::Button,
    pub clock_box: gtk4::Box,
    pub clock_hh_label: gtk4::Label,
    pub clock_mm_label: gtk4::Label,
    pub clock_day_label: gtk4::Label,
    pub clock_inline_label: gtk4::Label,
    pub record_pill_btn: gtk4::Button,
    pub cast_pill_btn: gtk4::Button,
    pub recording_state: Rc<Cell<(bool, u64)>>,
    pub locale: Rc<Cell<UiLocale>>,
    pub activity_capsule: gtk4::Box,
    pub custom_capsules_box: gtk4::Box,
    pub mpris_btn: gtk4::Button,
    pub telemetry_pod: gtk4::Box,
    pub monitor_cells: [MonitorCell; 4],
    pub tray_box: gtk4::Box,
    pub controls_pod: gtk4::Box,
    pub actions_pod: gtk4::Box,
    pub pod_buttons: [gtk4::Button; 6],
    pub notif_btn: gtk4::Button,
    pub notif_box: gtk4::Box,
    pub wireless_batt_btn: gtk4::Button,
    pub wireless_batt_box: gtk4::Box,
    pub wireless_batt_icon: gtk4::Image,
}

/// Result of calling [`LayoutReflowController::apply`] indicating whether callers should
/// synchronously refresh clock/telemetry labels and item strips.
pub(super) struct ReflowOutcome {
    pub applied_immediately: bool,
    pub rebuild_strips: bool,
}

/// Stateful geometry coordinator preventing duplicate Layer-Shell re-anchoring and debouncing
/// live slider width/gap drags while flipping edges and rail styles immediately.
pub(super) struct LayoutReflowController {
    pub current_edge: Rc<Cell<DockEdge>>,
    pub current_rail_w: Rc<Cell<i32>>,
    applied_geometry: Rc<Cell<Option<RailGeometry>>>,
    geometry_timer: Rc<RefCell<Option<glib::SourceId>>>,
    targets: RailReflowTargets,
}

impl LayoutReflowController {
    pub fn new(
        current_edge: Rc<Cell<DockEdge>>,
        current_rail_w: Rc<Cell<i32>>,
        targets: RailReflowTargets,
    ) -> Self {
        Self {
            current_edge,
            current_rail_w,
            applied_geometry: Rc::new(Cell::new(None)),
            geometry_timer: Rc::new(RefCell::new(None)),
            targets,
        }
    }

    pub fn apply(&mut self, model: &ShellModel, debounce: bool) -> ReflowOutcome {
        let edge = model.snapshot.rail_edge;
        let style = model.snapshot.rail_style;
        let show_telemetry = model.snapshot.rail_show_telemetry;
        let rail_w = i32::from(model.theme.geometry.rail_width_px);
        let gap = i32::from(model.theme.geometry.layout_gap_px);
        let is_soft_island = model.theme.corner_profile == CornerProfile::SoftTactile;
        let inset = match style {
            RailStyle::FloatingIslands => i32::from(model.theme.geometry.island_margin_px),
            RailStyle::UnifiedSpine => {
                if is_soft_island {
                    8
                } else {
                    0
                }
            }
        };
        let island_gap = i32::from(model.theme.geometry.island_gap_px);

        if let Some(prev) = self.geometry_timer.borrow_mut().take() {
            prev.remove();
        }

        let target_geom = RailGeometry {
            edge,
            style,
            show_telemetry,
            rail_w,
            inset,
            island_gap,
            gap,
        };
        let prev_applied = self.applied_geometry.get();
        if prev_applied == Some(target_geom) {
            return ReflowOutcome {
                applied_immediately: false,
                rebuild_strips: false,
            };
        }
        let edge_changed = prev_applied.is_some_and(|old| old.edge != edge);
        let style_changed = prev_applied.is_none_or(|old| old.style != style);
        let orientation_changed =
            prev_applied.is_some_and(|old| old.edge.is_horizontal() != edge.is_horizontal());
        let rail_w_changed = prev_applied.is_some_and(|old| old.rail_w != rail_w);
        self.targets.locale.set(model.locale());

        // Whenever `DockEdge` or `RailStyle` changes, NEVER debounce: reparent & remap immediately!
        if !debounce || edge_changed || style_changed {
            self.applied_geometry.set(Some(target_geom));
            self.current_edge.set(edge);
            self.current_rail_w.set(rail_w);
            self.targets.commit(
                edge,
                style,
                show_telemetry,
                rail_w,
                inset,
                island_gap,
                gap,
                style_changed,
                orientation_changed || (prev_applied.is_some() && style_changed),
            );
            return ReflowOutcome {
                applied_immediately: true,
                rebuild_strips: edge_changed || style_changed || rail_w_changed,
            };
        }

        let applied_ref = Rc::clone(&self.applied_geometry);
        let cur_edge_ref = Rc::clone(&self.current_edge);
        let cur_rw_ref = Rc::clone(&self.current_rail_w);
        let timer_slot = Rc::clone(&self.geometry_timer);
        let targets = self.targets.clone();

        let src = glib::timeout_add_local(Duration::from_millis(25), move || {
            *timer_slot.borrow_mut() = None;
            let prev = applied_ref.get();
            if prev != Some(target_geom) {
                let did_flip_orientation =
                    prev.is_some_and(|old| old.edge.is_horizontal() != edge.is_horizontal());
                let did_flip_style = prev.is_none_or(|old| old.style != style);
                applied_ref.set(Some(target_geom));
                cur_edge_ref.set(edge);
                cur_rw_ref.set(rail_w);
                targets.commit(
                    edge,
                    style,
                    show_telemetry,
                    rail_w,
                    inset,
                    island_gap,
                    gap,
                    did_flip_style,
                    did_flip_orientation || did_flip_style,
                );
            }
            glib::ControlFlow::Break
        });
        *self.geometry_timer.borrow_mut() = Some(src);

        ReflowOutcome {
            applied_immediately: false,
            rebuild_strips: false,
        }
    }
}

impl Drop for LayoutReflowController {
    fn drop(&mut self) {
        if let Some(src) = self.geometry_timer.borrow_mut().take() {
            src.remove();
        }
    }
}

impl RailReflowTargets {
    // Flat rail layout metrics and style flags (9 args + &self) committed atomically.
    #[allow(clippy::too_many_arguments)]
    fn commit(
        &self,
        edge: DockEdge,
        style: RailStyle,
        show_telemetry: bool,
        rail_w: i32,
        inset: i32,
        island_gap: i32,
        gap: i32,
        reparent_for_style: bool,
        remap_for_layout_change: bool,
    ) {
        if reparent_for_style {
            self.host.mount_sections(
                style,
                &self.brand_btn,
                &self.start_divider,
                &self.workspaces_box,
                &self.running_apps_box,
                &self.clock_btn,
                &self.record_pill_btn,
                &self.cast_pill_btn,
                &self.activity_capsule,
                &self.telemetry_pod,
                &self.tray_box,
                &self.controls_pod,
                &self.actions_pod,
            );
        }

        self.telemetry_pod.set_visible(show_telemetry);

        let horizontal = edge.is_horizontal();
        let dims = RailCellDims::for_rail(rail_w);
        let orient = if horizontal {
            gtk4::Orientation::Horizontal
        } else {
            gtk4::Orientation::Vertical
        };

        self.brand_btn
            .set_size_request(if horizontal { 48 } else { dims.cell_dim }, dims.cell_dim);
        self.clock_btn.set_size_request(
            if horizontal { -1 } else { dims.cell_dim },
            if horizontal { dims.cell_dim } else { -1 },
        );
        let (recording_active, recording_elapsed_ms) = self.recording_state.get();
        render_recording_pill(
            &self.record_pill_btn,
            recording_active,
            recording_elapsed_ms,
            horizontal,
            rail_w,
            self.locale.get(),
        );
        self.mpris_btn.set_size_request(
            if horizontal { -1 } else { dims.pod_btn_dim },
            dims.pod_btn_dim,
        );
        for btn in &self.pod_buttons {
            btn.set_size_request(dims.pod_btn_dim, dims.pod_btn_dim);
        }
        self.notif_btn.set_size_request(
            if horizontal { -1 } else { dims.pod_btn_dim },
            if horizontal { dims.pod_btn_dim } else { -1 },
        );
        self.wireless_batt_btn.set_size_request(
            if horizontal { -1 } else { dims.pod_btn_dim },
            if horizontal { dims.pod_btn_dim } else { -1 },
        );
        self.wireless_batt_box.set_orientation(orient);
        self.wireless_batt_box
            .set_spacing(if horizontal { 4 } else { 1 });
        self.wireless_batt_icon
            .set_pixel_size(if rail_w <= 46 { 14 } else { 16 });

        let zone_gap = gap.max(4);
        let item_gap = (zone_gap / 2).max(2);
        for b in [
            &self.host.spine_start_box,
            &self.host.spine_center_box,
            &self.host.spine_end_box,
        ] {
            b.set_spacing(zone_gap);
        }
        for b in [&self.workspaces_box, &self.running_apps_box] {
            b.set_spacing(item_gap);
        }

        for b in [
            &self.workspaces_box,
            &self.running_apps_box,
            &self.clock_box,
            &self.activity_capsule,
            &self.custom_capsules_box,
            &self.telemetry_pod,
            &self.tray_box,
            &self.controls_pod,
            &self.actions_pod,
            &self.notif_box,
        ] {
            b.set_orientation(orient);
        }
        for cell in &self.monitor_cells {
            cell.btn.set_size_request(
                if horizontal { -1 } else { dims.pod_btn_dim },
                if horizontal {
                    dims.pod_btn_dim.min(34)
                } else {
                    -1
                },
            );
            cell.inner_box.set_orientation(orient);
            cell.inner_box.set_spacing(if horizontal { 4 } else { 2 });
            let xalign = if horizontal { 1.0 } else { 0.5 };
            cell.num_label.set_xalign(xalign);
            if let Some(ref sub) = cell.sub_label {
                sub.set_xalign(xalign);
            }
            if let Some(ref gauge) = cell.gauge {
                if horizontal {
                    gauge.set_content_width(3);
                    gauge.set_content_height(22);
                } else {
                    gauge.set_content_width(24);
                    gauge.set_content_height(2);
                }
                cell.gauge_vertical.set(horizontal);
                gauge.queue_draw();
            }
        }

        self.clock_hh_label.set_visible(!horizontal);
        self.clock_mm_label.set_visible(!horizontal);
        self.clock_day_label.set_visible(!horizontal);
        self.clock_inline_label.set_visible(horizontal);

        self.host.apply_anchors_and_orientation(
            style,
            edge,
            rail_w,
            inset,
            island_gap,
            remap_for_layout_change,
        );
    }
}
