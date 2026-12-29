//! Island visibility predicate, Stage handoff suspension, 4-edge anchors/orientation, dynamic
//! sibling margin synchronization, and frame-clock-safe `Priority::LOW` hide/remap reclaim.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, LayerShell};
use niridesk_ipc::{DockEdge, RailStyle};

use super::RailIslandHost;
use crate::surfaces::{
    disarm_window_tooltip_query, surface_is_frame_preparing, unmap_window_when_frame_idle,
};

const UNREALIZE_FRAME_RETRY_MS: u64 = 24;
const MAX_UNREALIZE_PREPARING_RETRIES: u8 = 125;

/// Disarm tooltips and unrealize a hidden/unmapped island only when no `GdkFrameClock` frame is
/// actively `GDK_FRAME_PREPARING`, re-deferring briefly instead of forcing synchronous teardown.
fn schedule_safe_island_unrealize(
    win_weak: glib::WeakRef<gtk4::ApplicationWindow>,
    still_hidden: Rc<dyn Fn() -> bool>,
    trim_allocator: bool,
    retries: u8,
) {
    let Some(win) = win_weak.upgrade() else {
        return;
    };
    if !still_hidden() || win.is_visible() || win.is_mapped() || !win.is_realized() {
        return;
    }
    disarm_window_tooltip_query(&win);
    if surface_is_frame_preparing(&win) {
        if retries < MAX_UNREALIZE_PREPARING_RETRIES {
            glib::timeout_add_local_once(
                std::time::Duration::from_millis(UNREALIZE_FRAME_RETRY_MS),
                move || {
                    schedule_safe_island_unrealize(
                        win_weak,
                        still_hidden,
                        trim_allocator,
                        retries.saturating_add(1),
                    );
                },
            );
        } else {
            tracing::warn!(retries, "skipping island unrealize after preparing frame-clock ceiling");
        }
        return;
    }
    let was_gl = crate::wayland_bridge::window_uses_gl_renderer(&win);
    crate::wayland_bridge::WaylandBlurManager::release_window_blur_if_bound(win.upcast_ref());
    WidgetExt::unrealize(&win);
    if was_gl {
        crate::wayland_bridge::schedule_gl_dmabuf_reclaim();
    }
    if trim_allocator {
        crate::daemon::schedule_coalesced_allocator_trim();
    }
}

/// Update Layer-Shell anchors and margins only where they differ from current state.
///
/// Clearing removed edges first without toggling unchanged shared edges avoids redundant
/// `zwlr_layer_surface_v1.{set_anchor,set_margin}` floods during rapid 240 Hz edge/style swaps.
fn sync_window_anchors_and_margins(
    win: &gtk4::ApplicationWindow,
    anchors: [(Edge, bool); 4],
    margins: [(Edge, i32); 4],
) {
    for (e, want) in anchors {
        if !want && win.is_anchor(e) {
            win.set_anchor(e, false);
        }
    }
    for (e, want) in anchors {
        if want && !win.is_anchor(e) {
            win.set_anchor(e, true);
        }
    }
    for (e, want) in margins {
        if win.margin(e) != want {
            win.set_margin(e, want);
        }
    }
}

/// Pure visibility predicate for island index `0..=4` (`nav`, `apps`, `center`, `telemetry`, `end`).
pub(crate) fn compute_island_should_be_visible(
    rail_visible: bool,
    style: RailStyle,
    has_running_apps: bool,
    has_telemetry_or_tray: bool,
    idx: usize,
) -> bool {
    if !rail_visible {
        return false;
    }
    match style {
        RailStyle::UnifiedSpine => idx == 0,
        RailStyle::FloatingIslands => match idx {
            0 | 2 | 4 => true,
            1 => has_running_apps,
            3 => has_telemetry_or_tray,
            _ => false,
        },
    }
}

impl RailIslandHost {
    fn bump_remap_gen(&self) -> u64 {
        let next = self.remap_gen.get().wrapping_add(1);
        self.remap_gen.set(next);
        next
    }

    fn island_hide_gen(&self, idx: usize) -> &Rc<Cell<u64>> {
        &self.hide_gens[idx]
    }

    fn bump_hide_gen(&self, idx: usize) -> u64 {
        let slot = self.island_hide_gen(idx);
        let next = slot.get().wrapping_add(1);
        slot.set(next);
        next
    }

    fn hidden_reclaim_pred(&self, idx: usize, hide_id: u64) -> Rc<dyn Fn() -> bool> {
        let gen_ref = Rc::clone(self.island_hide_gen(idx));
        let stage_ref = Rc::clone(&self.stage_suspended);
        let vis_ref = Rc::clone(&self.rail_visible);
        let style_ref = Rc::clone(&self.active_style);
        let apps_ref = Rc::clone(&self.has_running_apps);
        let tele_ref = Rc::clone(&self.has_telemetry_or_tray);
        Rc::new(move || {
            gen_ref.get() == hide_id
                && (stage_ref.get()
                    || !compute_island_should_be_visible(
                        vis_ref.get(),
                        style_ref.get(),
                        apps_ref.get(),
                        tele_ref.get(),
                        idx,
                    ))
        })
    }

    fn show_island(&self, idx: usize, win: &gtk4::ApplicationWindow) {
        self.bump_hide_gen(idx);
        win.set_opacity(1.0);
        win.set_can_target(true);
        if !win.is_visible() {
            win.set_visible(true);
        }
    }

    fn defer_hide_island(&self, idx: usize, win: &gtk4::ApplicationWindow) {
        // Clear pointer hit-targeting and disarm any pending GTK4 tooltip timeout before
        // hiding/unmapping so GTK4 never invokes `gdk_surface_get_device_position(NULL)`.
        disarm_window_tooltip_query(win);
        if !win.is_visible() {
            if win.is_realized() && !win.is_mapped() && !self.island_should_be_visible(idx) {
                let hide_id = self.bump_hide_gen(idx);
                let pred = self.hidden_reclaim_pred(idx, hide_id);
                schedule_safe_island_unrealize(win.downgrade(), pred, false, 0);
            }
            return;
        }
        let hide_id = self.bump_hide_gen(idx);
        let gen_ref = Rc::clone(self.island_hide_gen(idx));
        let pred = self.hidden_reclaim_pred(idx, hide_id);
        let win_reclaim = win.downgrade();
        unmap_window_when_frame_idle(
            win.clone(),
            move || gen_ref.get() == hide_id,
            move || {
                // Reclaim hidden satellite island Mesa EGL swapchain / DMA-BUF buffers after a
                // brief idle beat so `UnifiedSpine` mode (and rapid style transitions) never pin
                // stale multi-buffered GPU surfaces indefinitely.
                glib::source::timeout_add_local_full(
                    std::time::Duration::from_millis(crate::daemon::island_reclaim_delay_ms(idx)),
                    glib::Priority::LOW,
                    move || {
                        schedule_safe_island_unrealize(win_reclaim.clone(), Rc::clone(&pred), true, 0);
                        glib::ControlFlow::Break
                    },
                );
            },
        );
    }

    pub(in crate::surfaces::rail) fn island_should_be_visible(&self, idx: usize) -> bool {
        if self.stage_suspended.get() {
            return false;
        }
        compute_island_should_be_visible(
            self.rail_visible.get(),
            self.active_style.get(),
            self.has_running_apps.get(),
            self.has_telemetry_or_tray.get(),
            idx,
        )
    }

    /// Suspend or restore all 5 GTK4 Rail island windows during `niridesk-stage --role full` handoff.
    ///
    /// When `suspended == true`, waits for frame-idle on each mapped island, unmaps it cleanly, and
    /// calls `WidgetExt::unrealize` + GL DMA-BUF reclaim + `malloc_trim(0)`. When `false`, restores
    /// GTK4 Rail immediately for zero-downtime fallback if `niridesk-stage` exits.
    pub fn set_stage_suspended(&self, suspended: bool) {
        if self.stage_suspended.get() == suspended {
            return;
        }
        self.stage_suspended.set(suspended);
        let _ = self.bump_remap_gen();
        if suspended {
            for (idx, win) in self.all_windows().into_iter().enumerate() {
                self.defer_hide_island(idx, win);
            }
        } else {
            self.sync_visibility();
            self.sync_dynamic_offsets();
        }
    }

    fn defer_remap_island(&self, idx: usize, win: &gtk4::ApplicationWindow, remap_id: u64) {
        if !win.is_visible() || !self.island_should_be_visible(idx) {
            return;
        }
        let gen_ref = Rc::clone(&self.remap_gen);
        let gen_idle = Rc::clone(&self.remap_gen);
        let win_remap = win.clone();
        let host_remap = self.clone();
        unmap_window_when_frame_idle(
            win.clone(),
            move || gen_ref.get() == remap_id,
            move || {
                // Defer remap by one idle turn so Wayland completes unmap before re-showing, and
                // re-check generation + visibility so stale callbacks never resurrect hidden islands.
                glib::idle_add_local_once(move || {
                    if gen_idle.get() == remap_id && host_remap.island_should_be_visible(idx) {
                        win_remap.set_can_target(true);
                        win_remap.set_visible(true);
                        host_remap.sync_dynamic_offsets();
                    }
                });
            },
        );
    }

    /// Update edge CSS classes, island orientations, Layer-Shell anchors, exclusive zones, and
    /// dynamic sibling margins for all 5 windows.
    pub fn apply_anchors_and_orientation(
        &self,
        style: RailStyle,
        edge: DockEdge,
        rail_w: i32,
        inset: i32,
        island_gap: i32,
        remap_for_layout_change: bool,
    ) {
        let remap_id = self.bump_remap_gen();
        self.active_style.set(style);
        self.active_edge.set(edge);
        self.active_inset.set(inset);
        self.active_island_gap.set(island_gap);
        self.last_apps_offset.set(-1);
        self.last_telemetry_offset.set(-1);

        let horizontal = edge.is_horizontal();
        let orient = if horizontal {
            gtk4::Orientation::Horizontal
        } else {
            gtk4::Orientation::Vertical
        };

        // Sync `.edge-{left,right,top,bottom}` on BOTH classic `root_center` and every floating island
        for w in [
            self.root_center.upcast_ref::<gtk4::Widget>(),
            self.nav_island.upcast_ref(),
            self.apps_island.upcast_ref(),
            self.center_island.upcast_ref(),
            self.telemetry_island.upcast_ref(),
            self.end_island.upcast_ref(),
        ] {
            for cls in ["edge-left", "edge-right", "edge-top", "edge-bottom"] {
                w.remove_css_class(cls);
            }
            w.add_css_class(edge.css_class());
        }

        self.root_center.set_orientation(orient);
        for b in [
            &self.spine_start_box,
            &self.spine_center_box,
            &self.spine_end_box,
            &self.nav_island,
            &self.apps_island,
            &self.center_island,
            &self.telemetry_island,
            &self.end_island,
        ] {
            b.set_orientation(orient);
        }

        let cross_w = if horizontal { -1 } else { rail_w };
        let cross_h = if horizontal { rail_w } else { -1 };
        self.root_center.set_size_request(cross_w, cross_h);
        for island in [
            &self.nav_island,
            &self.apps_island,
            &self.center_island,
            &self.telemetry_island,
            &self.end_island,
        ] {
            island.set_size_request(cross_w, cross_h);
        }

        match style {
            RailStyle::FloatingIslands => {
                // Setting the non-cross axis default size to `1` tells gtk4-layer-shell to hug
                // each island's exact minimal content bounds with zero extra transparent border.
                let def_w = if horizontal { 1 } else { rail_w };
                let def_h = if horizontal { rail_w } else { 1 };
                for win in self.all_windows() {
                    win.set_default_size(def_w, def_h);
                }

                if crate::wayland_bridge::layer_shell_supported() {
                    let (primary, opp, start_edge, end_edge) = match edge {
                        DockEdge::Left => (Edge::Left, Edge::Right, Edge::Top, Edge::Bottom),
                        DockEdge::Right => (Edge::Right, Edge::Left, Edge::Top, Edge::Bottom),
                        DockEdge::Top => (Edge::Top, Edge::Bottom, Edge::Left, Edge::Right),
                        DockEdge::Bottom => (Edge::Bottom, Edge::Top, Edge::Left, Edge::Right),
                    };
                    // 1. Center Dynamic Island: single-edge anchor -> auto-centered + owns the
                    //    single authoritative `exclusive_zone` (`rail_w + inset`).
                    sync_window_anchors_and_margins(
                        &self.center_window,
                        [(primary, true), (opp, false), (start_edge, false), (end_edge, false)],
                        [(primary, inset), (opp, 0), (start_edge, 0), (end_edge, 0)],
                    );
                    self.center_window.auto_exclusive_zone_enable();
                    for (w, sec, other, sec_margin) in [
                        (&self.nav_window, start_edge, end_edge, Some(inset)),
                        (&self.apps_window, start_edge, end_edge, None),
                        (&self.end_window, end_edge, start_edge, Some(inset)),
                        (&self.telemetry_window, end_edge, start_edge, None),
                    ] {
                        let keep_sec_m = sec_margin.unwrap_or_else(|| if w.is_anchor(sec) { w.margin(sec) } else { 0 });
                        sync_window_anchors_and_margins(
                            w,
                            [(primary, true), (sec, true), (opp, false), (other, false)],
                            [(primary, inset), (sec, keep_sec_m), (opp, 0), (other, 0)],
                        );
                        w.set_exclusive_zone(-1);
                    }
                }

                self.sync_dynamic_offsets();
                self.sync_visibility();

                if remap_for_layout_change {
                    for (idx, win) in self.all_windows().into_iter().enumerate() {
                        if win.is_visible() && self.island_should_be_visible(idx) {
                            self.defer_remap_island(idx, win, remap_id);
                        }
                    }
                }
            }
            RailStyle::UnifiedSpine => {
                // Frame-clock-safe hide for the 4 secondary island windows; stretch `nav_window`
                // (`niridesk-rail`) along all 3 edges.
                for (idx, secondary) in [
                    (1, &self.apps_window),
                    (2, &self.center_window),
                    (3, &self.telemetry_window),
                    (4, &self.end_window),
                ] {
                    self.defer_hide_island(idx, secondary);
                }
                self.nav_window.set_default_size(
                    if horizontal { 0 } else { rail_w },
                    if horizontal { rail_w } else { 0 },
                );
                if crate::wayland_bridge::layer_shell_supported() {
                    let (a, b, c, off) = match edge {
                        DockEdge::Left => (Edge::Left, Edge::Top, Edge::Bottom, Edge::Right),
                        DockEdge::Right => (Edge::Right, Edge::Top, Edge::Bottom, Edge::Left),
                        DockEdge::Top => (Edge::Top, Edge::Left, Edge::Right, Edge::Bottom),
                        DockEdge::Bottom => (Edge::Bottom, Edge::Left, Edge::Right, Edge::Top),
                    };
                    sync_window_anchors_and_margins(
                        &self.nav_window,
                        [(a, true), (b, true), (c, true), (off, false)],
                        [(a, inset), (b, inset), (c, inset), (off, 0)],
                    );
                    self.nav_window.auto_exclusive_zone_enable();
                }

                if remap_for_layout_change && self.nav_window.is_visible() {
                    self.defer_remap_island(0, &self.nav_window, remap_id);
                }
            }
        }
    }

    /// Recompute `apps_window` and `telemetry_window` margins relative to `nav_window` and `end_window`.
    pub fn sync_dynamic_offsets(&self) {
        if !self.active_style.get().is_floating() || !crate::wayland_bridge::layer_shell_supported() {
            return;
        }
        let edge = self.active_edge.get();
        let horizontal = edge.is_horizontal();
        let inset = self.active_inset.get();
        let gap = self.active_island_gap.get();

        let (start_edge, end_edge) = match edge {
            DockEdge::Left | DockEdge::Right => (Edge::Top, Edge::Bottom),
            DockEdge::Top | DockEdge::Bottom => (Edge::Left, Edge::Right),
        };

        let nav_ext =
            self.measure_island_main_extent(&self.nav_window, &self.nav_island, horizontal);
        let apps_offset = inset + nav_ext + gap;
        if self.last_apps_offset.get() != apps_offset {
            self.last_apps_offset.set(apps_offset);
            self.apps_window.set_margin(start_edge, apps_offset);
        }

        let end_ext =
            self.measure_island_main_extent(&self.end_window, &self.end_island, horizontal);
        let tele_offset = inset + end_ext + gap;
        if self.last_telemetry_offset.get() != tele_offset {
            self.last_telemetry_offset.set(tele_offset);
            self.telemetry_window.set_margin(end_edge, tele_offset);
        }
    }

    /// Synchronize visibility of all 5 island windows with `rail_visible`, `stage_suspended`,
    /// `active_style`, and elastic content flags (`has_running_apps`, `has_telemetry_or_tray`).
    pub fn sync_visibility(&self) {
        let vis = self.rail_visible.get() && !self.stage_suspended.get();
        if !vis {
            for (idx, win) in self.all_windows().into_iter().enumerate() {
                // Skip if the window is already retiring (opacity 0.0 via `BarToggle`'s deferred unmap).
                if win.is_visible() && win.opacity() > 0.01 {
                    self.defer_hide_island(idx, win);
                } else if !win.is_visible() && win.is_realized() && !win.is_mapped() {
                    let hide_id = self.bump_hide_gen(idx);
                    let pred = self.hidden_reclaim_pred(idx, hide_id);
                    schedule_safe_island_unrealize(win.downgrade(), pred, false, 0);
                }
            }
            return;
        }

        match self.active_style.get() {
            RailStyle::FloatingIslands => {
                self.show_island(0, &self.nav_window);
                if self.has_running_apps.get() {
                    self.show_island(1, &self.apps_window);
                } else {
                    self.defer_hide_island(1, &self.apps_window);
                }
                self.show_island(2, &self.center_window);
                if self.has_telemetry_or_tray.get() {
                    self.show_island(3, &self.telemetry_window);
                } else {
                    self.defer_hide_island(3, &self.telemetry_window);
                }
                self.show_island(4, &self.end_window);
                self.sync_dynamic_offsets();
            }
            RailStyle::UnifiedSpine => {
                self.show_island(0, &self.nav_window);
                for (idx, secondary) in [
                    (1, &self.apps_window),
                    (2, &self.center_window),
                    (3, &self.telemetry_window),
                    (4, &self.end_window),
                ] {
                    self.defer_hide_island(idx, secondary);
                }
            }
        }
    }
}
