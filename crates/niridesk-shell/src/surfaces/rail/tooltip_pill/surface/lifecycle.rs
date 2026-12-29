//! `RailTooltipSurface` construction, monitor sync, safe tooltip disarm/hide, and
//! warm-glide hover debounce state machine.
//!
//! - **Owns**: `RailTooltipSurface::{new, set_stage_delegated, sync_monitor, hide_immediately,
//!   handle_hover, present_with_copy}` and `TOOLTIP_WARM_WINDOW`.
//! - **Does NOT own**: Natural widget measurement / Layer-Shell edge placement (`presentation`)
//!   or pure width/margin/formatting helpers (`layout`).
//! - **Safety invariants**: Always constructs the window with `KeyboardMode::None`,
//!   `install_click_through_guard`, `exclusive_zone = 0`, and `can_target(false)` on the window
//!   and every child widget; always calls `disarm_window_tooltip_query` before hiding.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk4::prelude::*;
use gtk4_layer_shell::{KeyboardMode, Layer, LayerShell};
use niridesk_ipc::DockEdge;
use tokio::sync::mpsc::UnboundedSender;

use super::super::identity::RailTooltipCopy;
use super::super::stage_resolve::resolve_stage_rail_tooltip_rich;
use super::{
    RailTooltipSurface, TOOLTIP_SHOW_DELAY_MS, apply_tooltip_presentation,
    build_stage_tooltip_state,
};
use crate::state::{ShellModel, UiEvent};
use crate::surfaces::{init_layer_window, sync_window_monitor};
use crate::wayland_bridge::install_click_through_guard;

/// Warm window after a tooltip was recently active: moving to a neighboring icon updates instantly (`<= 40ms`).
const TOOLTIP_WARM_WINDOW: Duration = Duration::from_millis(800);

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
        if crate::wayland_bridge::layer_shell_supported() {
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

    /// Immediately cancel any armed hover dwell timer and hide the tooltip surface once frame-idle.
    pub fn hide_immediately(&self) {
        let hide_gen = self.hover_gen.get().wrapping_add(1);
        self.hover_gen.set(hide_gen);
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
            let gen_ref = Rc::clone(&self.hover_gen);
            crate::surfaces::unmap_window_when_frame_idle(
                self.window.clone(),
                move || gen_ref.get() == hide_gen,
                || {},
            );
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

        let win_weak = self.window.downgrade();
        let pill_weak = self.pill.downgrade();
        let primary_weak = self.primary_label.downgrade();
        let tech_weak = self.tech_id_badge.downgrade();
        let secondary_weak = self.secondary_label.downgrade();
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
                    let (
                        Some(win),
                        Some(pill),
                        Some(primary_lbl),
                        Some(tech_lbl),
                        Some(secondary_lbl),
                    ) = (
                        win_weak.upgrade(),
                        pill_weak.upgrade(),
                        primary_weak.upgrade(),
                        tech_weak.upgrade(),
                        secondary_weak.upgrade(),
                    )
                    else {
                        return;
                    };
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
        // Bump generation so a rapid warm-glide show cancels any in-flight deferred hide.
        self.hover_gen.set(self.hover_gen.get().wrapping_add(1));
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
