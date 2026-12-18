//! `Nyx Rail` 4-Way `DockEdge` Geometry & Orientation Reflow Engine.
//!
//! ## What This Module Owns
//! - `RailCellDims` & `RailGeometry` dimension calculations locked to `rail_width_px` (`44`/`48`/`52`px).
//! - `LayoutReflowController` + `RailReflowTargets`: atomic 4-edge (`Left` / `Right` / `Top` / `Bottom`)
//!   Layer-Shell anchor & margin updates, `auto_exclusive_zone_enable()`, sub-widget orientation
//!   flipping (`Vertical` <-> `Horizontal`), `SoftTactile` inset margins, `25ms` width/gap debounce,
//!   and immediate unmap/remap on `DockEdge` changes so Niri recalculates exclusive zone bounds.
//!
//! ## What This Module Does NOT Own
//! - Child item content rebuilds (`workspaces`, `running_apps`, `sni_tray_ui`), clock text updates
//!   (`status_pills`), or theme stylesheet generation (`selandia-design`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, LayerShell};
use selandia_design::CornerProfile;
use selandia_ipc::{DockEdge, UiLocale};

use super::status_pills::render_recording_pill;
use super::telemetry::MonitorCell;
use crate::state::ShellModel;

#[derive(Clone, Copy, PartialEq, Eq)]
struct RailGeometry {
    edge: DockEdge,
    rail_w: i32,
    inset: i32,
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

/// Cloned GTK widget handles mutated together whenever `DockEdge`, `rail_width_px`, or `gap` updates.
#[derive(Clone)]
pub(super) struct RailReflowTargets {
    pub window: gtk4::ApplicationWindow,
    pub root_center: gtk4::CenterBox,
    pub start_box: gtk4::Box,
    pub brand_btn: gtk4::Button,
    pub workspaces_box: gtk4::Box,
    pub running_apps_box: gtk4::Box,
    pub center_box: gtk4::Box,
    pub clock_btn: gtk4::Button,
    pub clock_box: gtk4::Box,
    pub clock_hh_label: gtk4::Label,
    pub clock_mm_label: gtk4::Label,
    pub clock_day_label: gtk4::Label,
    pub clock_inline_label: gtk4::Label,
    pub record_pill_btn: gtk4::Button,
    pub recording_state: Rc<Cell<(bool, u64)>>,
    pub locale: Rc<Cell<UiLocale>>,
    pub activity_capsule: gtk4::Box,
    pub mpris_btn: gtk4::Button,
    pub telemetry_pod: gtk4::Box,
    pub monitor_cells: [MonitorCell; 4],
    pub tray_box: gtk4::Box,
    pub controls_pod: gtk4::Box,
    pub actions_pod: gtk4::Box,
    pub pod_buttons: [gtk4::Button; 7],
    pub notif_btn: gtk4::Button,
    pub notif_box: gtk4::Box,
    pub wireless_batt_btn: gtk4::Button,
    pub wireless_batt_box: gtk4::Box,
    pub wireless_batt_icon: gtk4::Image,
    pub end_box: gtk4::Box,
}

/// Result of calling [`LayoutReflowController::apply`] indicating whether callers should
/// synchronously refresh clock/telemetry labels and item strips.
pub(super) struct ReflowOutcome {
    pub applied_immediately: bool,
    pub rebuild_strips: bool,
}

/// Stateful geometry coordinator preventing duplicate Layer-Shell re-anchoring and debouncing
/// live slider width/gap drags while flipping edges immediately.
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
        let rail_w = i32::from(model.theme.geometry.rail_width_px);
        let gap = i32::from(model.theme.geometry.layout_gap_px);
        let is_soft_island = model.theme.corner_profile == CornerProfile::SoftTactile;
        let inset = if is_soft_island { 8 } else { 0 };

        if let Some(prev) = self.geometry_timer.borrow_mut().take() {
            prev.remove();
        }

        let target_geom = RailGeometry {
            edge,
            rail_w,
            inset,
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
        let orientation_changed =
            prev_applied.is_some_and(|old| old.edge.is_horizontal() != edge.is_horizontal());
        let rail_w_changed = prev_applied.is_some_and(|old| old.rail_w != rail_w);
        self.targets.locale.set(model.locale());

        // Whenever `DockEdge` itself changes, NEVER debounce: reflow & remap immediately!
        if !debounce || edge_changed {
            self.applied_geometry.set(Some(target_geom));
            self.current_edge.set(edge);
            self.current_rail_w.set(rail_w);
            self.targets
                .commit(edge, rail_w, inset, gap, orientation_changed);
            return ReflowOutcome {
                applied_immediately: true,
                rebuild_strips: edge_changed || rail_w_changed,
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
                applied_ref.set(Some(target_geom));
                cur_edge_ref.set(edge);
                cur_rw_ref.set(rail_w);
                targets.commit(edge, rail_w, inset, gap, did_flip_orientation);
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

impl RailReflowTargets {
    fn commit(
        &self,
        edge: DockEdge,
        rail_w: i32,
        inset: i32,
        gap: i32,
        remap_for_edge_change: bool,
    ) {
        for cls in ["edge-left", "edge-right", "edge-top", "edge-bottom"] {
            self.root_center.remove_css_class(cls);
        }
        self.root_center.add_css_class(edge.css_class());

        let horizontal = edge.is_horizontal();
        let dims = RailCellDims::for_rail(rail_w);
        let orient = if horizontal {
            gtk4::Orientation::Horizontal
        } else {
            gtk4::Orientation::Vertical
        };

        self.window.set_default_size(
            if horizontal { 0 } else { rail_w },
            if horizontal { rail_w } else { 0 },
        );
        self.root_center.set_size_request(
            if horizontal { -1 } else { rail_w },
            if horizontal { rail_w } else { -1 },
        );

        self.brand_btn.set_size_request(dims.cell_dim, dims.cell_dim);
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
        self.mpris_btn
            .set_size_request(dims.pod_btn_dim, dims.pod_btn_dim);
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
        for b in [&self.start_box, &self.center_box, &self.end_box] {
            b.set_spacing(zone_gap);
        }
        for b in [&self.workspaces_box, &self.running_apps_box] {
            b.set_spacing(item_gap);
        }

        for b in [
            &self.start_box,
            &self.workspaces_box,
            &self.running_apps_box,
            &self.center_box,
            &self.clock_box,
            &self.activity_capsule,
            &self.telemetry_pod,
            &self.tray_box,
            &self.controls_pod,
            &self.actions_pod,
            &self.notif_box,
            &self.end_box,
        ] {
            b.set_orientation(orient);
        }
        for cell in &self.monitor_cells {
            cell.btn.set_size_request(
                if horizontal { -1 } else { dims.pod_btn_dim },
                if horizontal {
                    dims.pod_btn_dim.min(28)
                } else {
                    -1
                },
            );
            cell.inner_box.set_orientation(orient);
            cell.inner_box.set_spacing(if horizontal { 4 } else { 0 });
        }
        self.root_center.set_orientation(orient);

        self.clock_hh_label.set_visible(!horizontal);
        self.clock_mm_label.set_visible(!horizontal);
        self.clock_day_label.set_visible(!horizontal);
        self.clock_inline_label.set_visible(horizontal);

        if gtk4_layer_shell::is_supported() {
            for e in [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom] {
                self.window.set_anchor(e, false);
                self.window.set_margin(e, 0);
            }
            match edge {
                DockEdge::Left => {
                    self.window.set_anchor(Edge::Left, true);
                    self.window.set_anchor(Edge::Top, true);
                    self.window.set_anchor(Edge::Bottom, true);
                    self.window.set_margin(Edge::Left, inset);
                    self.window.set_margin(Edge::Top, inset);
                    self.window.set_margin(Edge::Bottom, inset);
                }
                DockEdge::Right => {
                    self.window.set_anchor(Edge::Right, true);
                    self.window.set_anchor(Edge::Top, true);
                    self.window.set_anchor(Edge::Bottom, true);
                    self.window.set_margin(Edge::Right, inset);
                    self.window.set_margin(Edge::Top, inset);
                    self.window.set_margin(Edge::Bottom, inset);
                }
                DockEdge::Top => {
                    self.window.set_anchor(Edge::Left, true);
                    self.window.set_anchor(Edge::Right, true);
                    self.window.set_anchor(Edge::Top, true);
                    self.window.set_margin(Edge::Top, inset);
                    self.window.set_margin(Edge::Left, inset);
                    self.window.set_margin(Edge::Right, inset);
                }
                DockEdge::Bottom => {
                    self.window.set_anchor(Edge::Left, true);
                    self.window.set_anchor(Edge::Right, true);
                    self.window.set_anchor(Edge::Bottom, true);
                    self.window.set_margin(Edge::Bottom, inset);
                    self.window.set_margin(Edge::Left, inset);
                    self.window.set_margin(Edge::Right, inset);
                }
            }
            self.window.auto_exclusive_zone_enable();
        }

        // Force clean unmap/remap when `DockEdge` flips so Niri immediately re-allocates
        // `3072×44` (`Top`/`Bottom`) vs `48×1728` (`Left`/`Right`) with zero stale GTK minimum size!
        if remap_for_edge_change && self.window.is_visible() {
            self.window.set_visible(false);
            self.window.set_visible(true);
        }
    }
}
