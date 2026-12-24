//! Wayland Layer-Shell hover tooltip pill surface, warm-glide debounce, 4-edge screen-clamped
//! margin solver, and Stage tooltip state projection.
//!
//! - **Owns**: `TOOLTIP_*` constants, `RailTooltipSurface`, `build_stage_tooltip_state`,
//!   `apply_tooltip_presentation`, `estimate_line_text_px`, `estimate_tooltip_width_px_rich`,
//!   `format_gtk4_fallback_tooltip`, `compute_tooltip_margins`, and `format_rate_short`.
//! - **Does NOT own**: Tooltip text identity resolvers (`identity`, `stage_resolve`).
//! - **Fault-isolation & focus invariants**: Strictly `KeyboardMode::None` +
//!   `install_click_through_guard` + `can_target(false)`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use niridesk_ipc::stage::StageTooltipState;
use niridesk_ipc::DockEdge;
use tokio::sync::mpsc::UnboundedSender;

use super::identity::RailTooltipCopy;
use super::stage_resolve::resolve_stage_rail_tooltip_rich;
use crate::state::{ShellModel, UiEvent};
use crate::surfaces::{init_layer_window, resolve_primary_gdk_monitor, sync_window_monitor};
use crate::wayland_bridge::{apply_empty_input_region, install_click_through_guard};

/// Initial hover dwell before surfacing a tooltip from idle (`200ms` prevents casual pass-through flicker).
pub(super) const TOOLTIP_SHOW_DELAY_MS: u64 = 200;
/// Warm window after a tooltip was recently active: moving to a neighboring icon updates instantly (`<= 40ms`).
const TOOLTIP_WARM_WINDOW: Duration = Duration::from_millis(800);
/// Gap between the optical rail's exclusive zone edge and the tooltip pill (`px`).
///
/// IMPORTANT: Because `niridesk-rail-tooltip` uses `Layer::Overlay` with `exclusive_zone = 0`,
/// Niri already offsets it past `niridesk-stage-rail`'s exclusive zone (`rail_w + margin`), just
/// like `niridesk-tray-menu` (`sni_tray_ui.rs`). Never add `rail_w` again here.
pub(super) const TOOLTIP_RAIL_GAP_PX: i32 = 6;
/// Screen-edge safety margin preventing clipping at monitor corners (`px`).
pub(super) const TOOLTIP_EDGE_CLAMP_PX: i32 = 8;
/// Maximum logical width of a 2-line tooltip card before ellipsization clamps it (`px`).
const TOOLTIP_MAX_WIDTH_PX: i32 = 520;

/// Lightweight click-through 2-line semantic hover tooltip surface paired with `niridesk-stage --role full`.
pub struct RailTooltipSurface {
    pub window: gtk4::ApplicationWindow,
    pub(super) pill: gtk4::Box,
    pub(super) primary_label: gtk4::Label,
    pub(super) tech_id_badge: gtk4::Label,
    pub(super) secondary_label: gtk4::Label,
    pending_timer: Rc<RefCell<Option<glib::SourceId>>>,
    hover_gen: Rc<Cell<u64>>,
    visible_now: Rc<Cell<bool>>,
    last_active_at: Rc<Cell<Option<Instant>>>,
    pub(super) last_edge: Rc<Cell<DockEdge>>,
    stage_delegated: Rc<Cell<bool>>,
    ui_tx: UnboundedSender<UiEvent>,
}

impl RailTooltipSurface {
    pub fn new(app: &gtk4::Application, ui_tx: UnboundedSender<UiEvent>) -> Self {
        let window = gtk4::ApplicationWindow::new(app);
        window.set_title(Some("NiriDesk Rail Tooltip"));
        window.set_resizable(false);
        init_layer_window(
            &window,
            "niridesk-rail-tooltip",
            Layer::Overlay,
            KeyboardMode::None,
        );
        install_click_through_guard(&window);
        if gtk4_layer_shell::is_supported() {
            window.set_exclusive_zone(0);
        }
        window.set_can_target(false);

        let pill = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        pill.add_css_class("nd-rail-tooltip-pill");
        pill.set_can_target(false);

        let row1 = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        row1.set_can_target(false);

        let primary_label = gtk4::Label::new(None);
        primary_label.add_css_class("nd-rail-tooltip-primary");
        primary_label.add_css_class("nd-user-content");
        primary_label.set_single_line_mode(true);
        primary_label.set_ellipsize(pango::EllipsizeMode::End);
        primary_label.set_max_width_chars(38);
        primary_label.set_halign(gtk4::Align::Start);
        primary_label.set_can_target(false);

        let tech_id_badge = gtk4::Label::new(None);
        tech_id_badge.add_css_class("nd-rail-tooltip-tech-id");
        tech_id_badge.add_css_class("nd-tabular");
        tech_id_badge.add_css_class("nd-user-content");
        tech_id_badge.set_single_line_mode(true);
        tech_id_badge.set_ellipsize(pango::EllipsizeMode::Middle);
        tech_id_badge.set_max_width_chars(24);
        tech_id_badge.set_valign(gtk4::Align::Center);
        tech_id_badge.set_can_target(false);
        tech_id_badge.set_visible(false);

        row1.append(&primary_label);
        row1.append(&tech_id_badge);

        let secondary_label = gtk4::Label::new(None);
        secondary_label.add_css_class("nd-rail-tooltip-secondary");
        secondary_label.add_css_class("nd-tabular");
        secondary_label.add_css_class("nd-user-content");
        secondary_label.set_single_line_mode(true);
        secondary_label.set_ellipsize(pango::EllipsizeMode::End);
        secondary_label.set_max_width_chars(56);
        secondary_label.set_halign(gtk4::Align::Start);
        secondary_label.set_can_target(false);
        secondary_label.set_visible(false);

        pill.append(&row1);
        pill.append(&secondary_label);
        window.set_child(Some(&pill));

        Self {
            window,
            pill,
            primary_label,
            tech_id_badge,
            secondary_label,
            pending_timer: Rc::new(RefCell::new(None)),
            hover_gen: Rc::new(Cell::new(0)),
            visible_now: Rc::new(Cell::new(false)),
            last_active_at: Rc::new(Cell::new(None)),
            last_edge: Rc::new(Cell::new(DockEdge::Top)),
            stage_delegated: Rc::new(Cell::new(false)),
            ui_tx,
        }
    }

    /// Enable or disable optical `niridesk-stage-tooltip` delegation (instant GTK4 fallback when `false`).
    pub fn set_stage_delegated(&self, delegated: bool) {
        let prev = self.stage_delegated.replace(delegated);
        if prev != delegated {
            self.hide_immediately();
        }
    }

    /// Rebind the tooltip window to the active primary monitor on display hotplug.
    pub fn sync_monitor(&self, target: Option<&gdk4::Monitor>) {
        sync_window_monitor(&self.window, target);
    }

    /// Immediately cancel any armed hover dwell timer and hide the tooltip surface.
    pub fn hide_immediately(&self) {
        self.hover_gen.set(self.hover_gen.get().wrapping_add(1));
        if let Some(src) = self.pending_timer.borrow_mut().take() {
            src.remove();
        }
        if self.visible_now.replace(false) {
            self.last_active_at.set(Some(Instant::now()));
        }
        if self.stage_delegated.get() {
            let _ = self.ui_tx.send(UiEvent::StageTooltipPush(None));
        }
        if self.window.is_visible() {
            crate::surfaces::disarm_window_tooltip_query(&self.window);
            self.window.set_visible(false);
        }
    }

    /// Process a `StageRailAction::HoverTargetChanged` event from `niridesk-stage`.
    pub fn handle_hover(
        &self,
        model: &ShellModel,
        target: Option<&str>,
        anchor_x: i32,
        anchor_y: i32,
        suppress: bool,
    ) {
        let Some(key) = target.filter(|s| !s.is_empty()) else {
            self.hide_immediately();
            return;
        };
        if suppress || !model.snapshot.rail_visible || key == "media" {
            self.hide_immediately();
            return;
        }
        let Some(copy) = resolve_stage_rail_tooltip_rich(model, key) else {
            self.hide_immediately();
            return;
        };

        let edge = model.snapshot.rail_edge;

        let is_warm = self.visible_now.get()
            || self
                .last_active_at
                .get()
                .is_some_and(|t| t.elapsed() <= TOOLTIP_WARM_WINDOW);
        if is_warm {
            // Instant glide when moving across adjacent top-bar items while active or within warm window.
            if let Some(src) = self.pending_timer.borrow_mut().take() {
                src.remove();
            }
            self.present_with_copy(&copy, edge, anchor_x, anchor_y);
            return;
        }

        if let Some(src) = self.pending_timer.borrow_mut().take() {
            src.remove();
        }
        let next_gen = self.hover_gen.get().wrapping_add(1);
        self.hover_gen.set(next_gen);

        let win = self.window.clone();
        let pill = self.pill.clone();
        let primary_lbl = self.primary_label.clone();
        let tech_lbl = self.tech_id_badge.clone();
        let secondary_lbl = self.secondary_label.clone();
        let gen_ref = Rc::clone(&self.hover_gen);
        let vis_ref = Rc::clone(&self.visible_now);
        let active_at_ref = Rc::clone(&self.last_active_at);
        let edge_ref = Rc::clone(&self.last_edge);
        let timer_ref = Rc::clone(&self.pending_timer);
        let stage_ref = Rc::clone(&self.stage_delegated);
        let tx_ref = self.ui_tx.clone();

        let src =
            glib::timeout_add_local_once(Duration::from_millis(TOOLTIP_SHOW_DELAY_MS), move || {
                *timer_ref.borrow_mut() = None;
                if gen_ref.get() != next_gen {
                    return;
                }
                if stage_ref.get() {
                    let _ = tx_ref.send(UiEvent::StageTooltipPush(Some(build_stage_tooltip_state(
                        &copy, edge, anchor_x, anchor_y,
                    ))));
                } else {
                    apply_tooltip_presentation(
                        &win,
                        &pill,
                        &primary_lbl,
                        &tech_lbl,
                        &secondary_lbl,
                        &edge_ref,
                        &copy,
                        edge,
                        anchor_x,
                        anchor_y,
                    );
                }
                vis_ref.set(true);
                active_at_ref.set(Some(Instant::now()));
            });
        *self.pending_timer.borrow_mut() = Some(src);
    }

    fn present_with_copy(
        &self,
        copy: &RailTooltipCopy,
        edge: DockEdge,
        anchor_x: i32,
        anchor_y: i32,
    ) {
        if self.stage_delegated.get() {
            let _ = self
                .ui_tx
                .send(UiEvent::StageTooltipPush(Some(build_stage_tooltip_state(
                    copy, edge, anchor_x, anchor_y,
                ))));
        } else {
            apply_tooltip_presentation(
                &self.window,
                &self.pill,
                &self.primary_label,
                &self.tech_id_badge,
                &self.secondary_label,
                &self.last_edge,
                copy,
                edge,
                anchor_x,
                anchor_y,
            );
        }
        self.visible_now.set(true);
        self.last_active_at.set(Some(Instant::now()));
    }
}

impl Drop for RailTooltipSurface {
    fn drop(&mut self) {
        if let Some(src) = self.pending_timer.borrow_mut().take() {
            src.remove();
        }
    }
}

pub(crate) fn build_stage_tooltip_state(
    copy: &RailTooltipCopy,
    edge: DockEdge,
    anchor_x: i32,
    anchor_y: i32,
) -> StageTooltipState {
    let (monitor_w, monitor_h) = gdk4::Display::default()
        .and_then(|d| resolve_primary_gdk_monitor(&d))
        .map(|m| {
            let g = m.geometry();
            (g.width().max(640), g.height().max(480))
        })
        .unwrap_or((1920, 1080));
    StageTooltipState {
        primary: copy.primary.clone(),
        tech_id: copy.tech_id.clone(),
        secondary: copy.secondary.clone(),
        edge: edge.as_slug().to_string(),
        anchor_x,
        anchor_y,
        monitor_w,
        monitor_h,
    }
    .sanitized()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn apply_tooltip_presentation(
    win: &gtk4::ApplicationWindow,
    pill: &gtk4::Box,
    primary_label: &gtk4::Label,
    tech_id_badge: &gtk4::Label,
    secondary_label: &gtk4::Label,
    last_edge: &Rc<Cell<DockEdge>>,
    copy: &RailTooltipCopy,
    edge: DockEdge,
    anchor_x: i32,
    anchor_y: i32,
) {
    primary_label.set_text(&copy.primary);
    if let Some(ref tid) = copy.tech_id {
        tech_id_badge.set_text(tid);
        tech_id_badge.set_visible(true);
    } else {
        tech_id_badge.set_text("");
        tech_id_badge.set_visible(false);
    }
    if let Some(ref sec) = copy.secondary {
        secondary_label.set_text(sec);
        secondary_label.set_visible(true);
    } else {
        secondary_label.set_text("");
        secondary_label.set_visible(false);
    }

    let (mon_w, mon_h) = gdk4::Display::default()
        .and_then(|d| resolve_primary_gdk_monitor(&d))
        .map(|m| {
            let g = m.geometry();
            (g.width().max(640), g.height().max(480))
        })
        .unwrap_or((1920, 1080));

    // Measure the REAL Pango/GTK4 natural dimensions of `pill` (never pass `set_default_size(1, 1)`
    // because ellipsized labels report a ~14px `"…"` minimum width and would collapse to `"..."`!).
    // Pairing `set_resizable(false)` with explicit measured natural size both displays full text
    // cleanly AND shrinks the Layer-Shell surface immediately when gliding from wide to compact tips.
    let max_w = (mon_w - 2 * TOOLTIP_EDGE_CLAMP_PX).clamp(84, TOOLTIP_MAX_WIDTH_PX);
    let (_, nat_w, _, _) = pill.measure(gtk4::Orientation::Horizontal, -1);
    let measured_w = if nat_w > 0 {
        nat_w.clamp(64, max_w)
    } else {
        estimate_tooltip_width_px_rich(copy).clamp(64, max_w)
    };
    let (_, nat_h, _, _) = pill.measure(gtk4::Orientation::Vertical, measured_w);
    let measured_h = if nat_h > 0 {
        nat_h.clamp(26, 120)
    } else if copy.secondary.is_some() {
        48
    } else {
        30
    };
    win.set_default_size(measured_w, measured_h);
    win.queue_resize();

    let (cross_margin, major_margin) = compute_tooltip_margins(
        edge,
        anchor_x,
        anchor_y,
        mon_w,
        mon_h,
        measured_w,
        measured_h,
    );

    if gtk4_layer_shell::is_supported() {
        if last_edge.replace(edge) != edge || !win.is_visible() {
            win.set_anchor(Edge::Top, false);
            win.set_anchor(Edge::Bottom, false);
            win.set_anchor(Edge::Left, false);
            win.set_anchor(Edge::Right, false);
            match edge {
                DockEdge::Top => {
                    win.set_anchor(Edge::Top, true);
                    win.set_anchor(Edge::Left, true);
                }
                DockEdge::Bottom => {
                    win.set_anchor(Edge::Bottom, true);
                    win.set_anchor(Edge::Left, true);
                }
                DockEdge::Left => {
                    win.set_anchor(Edge::Left, true);
                    win.set_anchor(Edge::Top, true);
                }
                DockEdge::Right => {
                    win.set_anchor(Edge::Right, true);
                    win.set_anchor(Edge::Top, true);
                }
            }
        }
        win.set_margin(Edge::Top, 0);
        win.set_margin(Edge::Bottom, 0);
        win.set_margin(Edge::Left, 0);
        win.set_margin(Edge::Right, 0);
        match edge {
            DockEdge::Top => {
                win.set_margin(Edge::Top, cross_margin);
                win.set_margin(Edge::Left, major_margin);
            }
            DockEdge::Bottom => {
                win.set_margin(Edge::Bottom, cross_margin);
                win.set_margin(Edge::Left, major_margin);
            }
            DockEdge::Left => {
                win.set_margin(Edge::Left, cross_margin);
                win.set_margin(Edge::Top, major_margin);
            }
            DockEdge::Right => {
                win.set_margin(Edge::Right, cross_margin);
                win.set_margin(Edge::Top, major_margin);
            }
        }
    }

    if !win.is_visible() {
        win.set_visible(true);
    }
    apply_empty_input_region(win);
}

fn estimate_line_text_px(text: &str, max_chars: usize) -> i32 {
    text.chars()
        .take(max_chars)
        .map(|c| if c.is_ascii() { 7 } else { 13 })
        .sum()
}

/// Estimate visual 2-line pill width (`px`) from Row 1 (`primary` + optional `tech_id`) and Row 2.
pub(crate) fn estimate_tooltip_width_px_rich(copy: &RailTooltipCopy) -> i32 {
    let primary_px = estimate_line_text_px(&copy.primary, 38);
    let tech_px = copy
        .tech_id
        .as_deref()
        .map(|t| estimate_line_text_px(t, 24) + 20)
        .unwrap_or(0);
    let row1_px = primary_px + tech_px;
    let row2_px = copy
        .secondary
        .as_deref()
        .map(|s| estimate_line_text_px(s, 56))
        .unwrap_or(0);
    (row1_px.max(row2_px) + 24).clamp(84, 460)
}

/// Format a structured [`RailTooltipCopy`] into a crisp 2-line string for GTK4 fallback tooltips
/// and screen-reader accessible labels.
pub(crate) fn format_gtk4_fallback_tooltip(copy: &RailTooltipCopy) -> String {
    let line1 = match copy.tech_id {
        Some(ref tid) => format!("{} ({tid})", copy.primary),
        None => copy.primary.clone(),
    };
    match copy.secondary {
        Some(ref sec) => format!("{line1}\n{sec}"),
        None => line1,
    }
}

/// Compute `(cross_edge_margin, major_axis_margin)` clamped safely within monitor bounds.
///
/// `cross_edge_margin` is strictly [`TOOLTIP_RAIL_GAP_PX`] (`6px`) because `exclusive_zone = 0`
/// already places the `Layer::Overlay` surface right outside `niridesk-stage-rail`'s exclusive zone.
pub(crate) fn compute_tooltip_margins(
    edge: DockEdge,
    anchor_x: i32,
    anchor_y: i32,
    monitor_w: i32,
    monitor_h: i32,
    pill_w: i32,
    pill_h: i32,
) -> (i32, i32) {
    let cross_margin = TOOLTIP_RAIL_GAP_PX;
    let major_margin = if edge.is_horizontal() {
        let raw = anchor_x - pill_w / 2;
        let max_left = (monitor_w - pill_w - TOOLTIP_EDGE_CLAMP_PX).max(TOOLTIP_EDGE_CLAMP_PX);
        raw.clamp(TOOLTIP_EDGE_CLAMP_PX, max_left)
    } else {
        let raw = anchor_y - pill_h / 2;
        let max_top = (monitor_h - pill_h - TOOLTIP_EDGE_CLAMP_PX).max(TOOLTIP_EDGE_CLAMP_PX);
        raw.clamp(TOOLTIP_EDGE_CLAMP_PX, max_top)
    };
    (cross_margin, major_margin)
}

pub(super) fn format_rate_short(bytes_per_sec: u64) -> String {
    if bytes_per_sec >= 1_000_000_000 {
        format!("{:.2} GB/s", bytes_per_sec as f64 / 1_000_000_000.0)
    } else if bytes_per_sec >= 1_000_000 {
        format!("{:.1} MB/s", bytes_per_sec as f64 / 1_000_000.0)
    } else if bytes_per_sec >= 1_000 {
        format!("{} KB/s", bytes_per_sec / 1_000)
    } else {
        format!("{bytes_per_sec} B/s")
    }
}
