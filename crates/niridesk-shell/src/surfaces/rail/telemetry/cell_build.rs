//! Instrument Strip cell widget construction, weak-ref click wiring, and NaN-safe Cairo gauge.
//!
//! - **What this file owns**: [`TelemetryCellShared`], [`build_monitor_cell`], and `draw_pill_bar`.
//! - **Does NOT own**: Live snapshot formatting/rendering (`render`) or rail orientation reflow.
//! - **Lifecycle safety**: Downgrades the `MonitorCell` inside the `NET` left-click closure so
//!   `btn -> clicked closure -> btn` never forms a strong reference cycle; sanitizes `NaN`/`±Inf`
//!   load fractions before drawing the Cairo pill bar.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::telemetry_policy::Severity;
use niridesk_ipc::{DockEdge, UiLocale};
use niridesk_sys::SystemTelemetrySnapshot;
use tokio::sync::mpsc::UnboundedSender;

use super::super::bundled_icons::build_tinted_telem_texture;
use super::render::render_monitor_cell;
use super::{MonitorCell, MonitorKind, TelemetryPalette};
use crate::state::UiEvent;

/// Borrowed state shared across the 4 Instrument Strip monitor cells during construction.
pub(super) struct TelemetryCellShared<'a> {
    pub latest_telemetry: &'a Rc<RefCell<Option<SystemTelemetrySnapshot>>>,
    pub net_connected: &'a Rc<Cell<bool>>,
    pub palette: &'a Rc<Cell<TelemetryPalette>>,
    pub current_edge: &'a Rc<Cell<DockEdge>>,
    pub locale: &'a Rc<Cell<UiLocale>>,
    pub ui_tx: &'a UnboundedSender<UiEvent>,
}

pub(super) fn build_monitor_cell(
    kind: MonitorKind,
    shared: &TelemetryCellShared<'_>,
) -> MonitorCell {
    let btn = gtk4::Button::new();
    btn.add_css_class("nd-telemetry-cell");
    btn.add_css_class("nd-telemetry-monitor");
    btn.add_css_class(kind.css_class());
    btn.set_cursor_from_name(Some("pointer"));

    let initial_horiz = shared.current_edge.get().is_horizontal();
    let orient = if initial_horiz {
        gtk4::Orientation::Horizontal
    } else {
        gtk4::Orientation::Vertical
    };
    let inner_box = gtk4::Box::new(orient, if initial_horiz { 4 } else { 2 });
    inner_box.set_halign(gtk4::Align::Center);
    inner_box.set_valign(gtk4::Align::Center);

    let load_fraction = Rc::new(Cell::new(0.0_f64));
    let severity = Rc::new(Cell::new(Severity::Normal));
    let gauge_vertical = Rc::new(Cell::new(initial_horiz));
    let net_show_ip = Rc::new(Cell::new(false));

    let (glyph, num_label, sub_label, arrows, net_rows, gauge) = if let Some(g) = kind.glyph() {
        let img = gtk4::Image::new();
        img.add_css_class("nd-telemetry-glyph");
        img.set_pixel_size(16);
        img.set_halign(gtk4::Align::Center);
        img.set_valign(gtk4::Align::Center);
        if let Some(tex) = build_tinted_telem_texture(g, shared.palette.get().ink_secondary) {
            img.set_paintable(Some(&tex));
        }

        let stack = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        stack.add_css_class("nd-telemetry-stack");
        stack.set_valign(gtk4::Align::Center);
        stack.set_halign(gtk4::Align::Center);

        let num = gtk4::Label::new(Some("--%"));
        num.add_css_class("nd-telemetry-num");
        num.set_width_chars(4);
        num.set_xalign(if initial_horiz { 1.0 } else { 0.5 });

        let sub = gtk4::Label::new(None);
        sub.add_css_class("nd-telemetry-sub");
        sub.set_width_chars(4);
        sub.set_xalign(if initial_horiz { 1.0 } else { 0.5 });
        sub.set_visible(false);

        stack.append(&num);
        stack.append(&sub);

        let area = gtk4::DrawingArea::new();
        area.add_css_class("nd-telemetry-gauge");
        if initial_horiz {
            area.set_content_width(3);
            area.set_content_height(22);
        } else {
            area.set_content_width(24);
            area.set_content_height(2);
        }
        area.set_halign(gtk4::Align::Center);
        area.set_valign(gtk4::Align::Center);
        {
            let frac_ref = Rc::clone(&load_fraction);
            let sev_ref = Rc::clone(&severity);
            let pal_ref = Rc::clone(shared.palette);
            let vert_ref = Rc::clone(&gauge_vertical);
            area.set_draw_func(move |_, cr, w, h| {
                let wf = f64::from(w).max(1.0);
                let hf = f64::from(h).max(1.0);
                let r = wf.min(hf) * 0.5;
                let pal = pal_ref.get();
                let raw_f = frac_ref.get();
                let frac = if raw_f.is_finite() {
                    raw_f.clamp(0.0, 1.0)
                } else {
                    0.0
                };

                let trough_alpha = if pal.dark { 0.15 } else { 0.13 };
                cr.set_source_rgba(
                    f64::from(pal.ink.r) / 255.0,
                    f64::from(pal.ink.g) / 255.0,
                    f64::from(pal.ink.b) / 255.0,
                    trough_alpha,
                );
                draw_pill_bar(cr, 0.0, 0.0, wf, hf, r);
                let _ = cr.fill();

                if frac > 0.0 {
                    let c = match sev_ref.get() {
                        Severity::Normal => pal.accent,
                        Severity::Warn => pal.warning,
                        Severity::Hot => pal.error,
                    };
                    cr.set_source_rgba(
                        f64::from(c.r) / 255.0,
                        f64::from(c.g) / 255.0,
                        f64::from(c.b) / 255.0,
                        0.95,
                    );
                    if vert_ref.get() {
                        let fh = (hf * frac).max(2.0).min(hf);
                        draw_pill_bar(cr, 0.0, hf - fh, wf, fh, r);
                    } else {
                        let fw = (wf * frac).max(2.0).min(wf);
                        draw_pill_bar(cr, 0.0, 0.0, fw, hf, r);
                    }
                    let _ = cr.fill();
                }
            });
        }

        inner_box.append(&img);
        inner_box.append(&stack);
        inner_box.append(&area);

        (Some(img), num, Some(sub), None, None, Some(area))
    } else {
        let stack = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        stack.set_valign(gtk4::Align::Center);
        stack.set_halign(gtk4::Align::Center);

        let row0 = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
        row0.set_halign(gtk4::Align::Center);
        let arrow_down = gtk4::Label::new(Some("↓"));
        arrow_down.add_css_class("nd-telemetry-arrow");
        let rx_lbl = gtk4::Label::new(Some("0K"));
        rx_lbl.add_css_class("nd-telemetry-num");
        rx_lbl.set_width_chars(5);
        rx_lbl.set_xalign(if initial_horiz { 1.0 } else { 0.5 });
        row0.append(&arrow_down);
        row0.append(&rx_lbl);

        let row1 = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
        row1.set_halign(gtk4::Align::Center);
        let arrow_up = gtk4::Label::new(Some("↑"));
        arrow_up.add_css_class("nd-telemetry-arrow");
        let tx_lbl = gtk4::Label::new(Some("0K"));
        tx_lbl.add_css_class("nd-telemetry-num");
        tx_lbl.set_width_chars(5);
        tx_lbl.set_xalign(if initial_horiz { 1.0 } else { 0.5 });
        row1.append(&arrow_up);
        row1.append(&tx_lbl);

        stack.append(&row0);
        stack.append(&row1);
        inner_box.append(&stack);

        (
            None,
            rx_lbl,
            Some(tx_lbl),
            Some([arrow_down, arrow_up]),
            Some([row0, row1]),
            None,
        )
    };

    btn.set_child(Some(&inner_box));

    let cell = MonitorCell {
        kind,
        btn: btn.clone(),
        inner_box,
        glyph,
        num_label,
        sub_label,
        arrows,
        net_rows,
        gauge,
        gauge_vertical,
        load_fraction,
        severity,
        net_show_ip: Rc::clone(&net_show_ip),
    };

    // Left-click: CPU/GPU/MEM open Studio perf-cockpit (matching Stage input.rs);
    // NET toggles IPv4 display cleanly inside the cell via a weak handle (zero cycle).
    if kind == MonitorKind::Net {
        let cell_weak = cell.downgrade();
        let tele_c = Rc::clone(shared.latest_telemetry);
        let conn_c = Rc::clone(shared.net_connected);
        let edge_c = Rc::clone(shared.current_edge);
        let loc_c = Rc::clone(shared.locale);
        btn.connect_clicked(move |_| {
            let Some(cell_c) = cell_weak.upgrade() else {
                return;
            };
            cell_c.net_show_ip.set(!cell_c.net_show_ip.get());
            render_monitor_cell(
                &cell_c,
                tele_c.borrow().as_ref(),
                conn_c.get(),
                edge_c.get().is_horizontal(),
                loc_c.get(),
            );
        });
    } else {
        let tx = shared.ui_tx.clone();
        let (target_tab, target_card) = kind.studio_target();
        btn.connect_clicked(move |_| {
            let _ = tx.send(UiEvent::OpenStudioCard {
                tab: target_tab,
                card_id: target_card.to_string(),
            });
        });
    }

    // Right-click: deep-jump straight into Studio's Telemetry Cockpit or Wi-Fi/NIC card.
    {
        let tx = shared.ui_tx.clone();
        let (target_tab, target_card) = kind.studio_target();
        let right = gtk4::GestureClick::new();
        right.set_button(3);
        right.connect_released(move |_, _, _, _| {
            let _ = tx.send(UiEvent::OpenStudioCard {
                tab: target_tab,
                card_id: target_card.to_string(),
            });
        });
        btn.add_controller(right);
    }

    // Intentionally attach NO scroll controller so scroll wheel has zero effect.
    cell
}

fn draw_pill_bar(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let rad = r.min(w * 0.5).min(h * 0.5);
    cr.new_sub_path();
    cr.arc(x + w - rad, y + rad, rad, -std::f64::consts::FRAC_PI_2, 0.0);
    cr.arc(
        x + w - rad,
        y + h - rad,
        rad,
        0.0,
        std::f64::consts::FRAC_PI_2,
    );
    cr.arc(
        x + rad,
        y + h - rad,
        rad,
        std::f64::consts::FRAC_PI_2,
        std::f64::consts::PI,
    );
    cr.arc(
        x + rad,
        y + rad,
        rad,
        std::f64::consts::PI,
        std::f64::consts::PI * 1.5,
    );
    cr.close_path();
}
