//! Widget tree construction, `Layer::Overlay` click-through wiring, monitor bottom-margin sync,
//! and startup prewarm sampling for `MicroOsdSurface`.
//!
//! - **Owns**: Building the `niridesk-osd` `ApplicationWindow`, pill layout, swatch Cairo draw
//!   callback, dynamic monitor margin updates, and non-activating prewarm sample mutation.
//! - **Does NOT own**: Payload formatting (`present.rs`) or hide timers (`lifecycle.rs`).
//! - **Safety boundaries**: Enforces `KeyboardMode::None`, `install_click_through_guard` (empty
//!   `0×0` input region on realize & map), and `can_target(false)` on outer/pill containers so
//!   clicks always pass through. The swatch `DrawingArea` closure captures only the `Cell` RGB
//!   value, never a widget reference.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use niridesk_design::tr;
use niridesk_ipc::{DockEdge, UiLocale};

use super::MicroOsdSurface;
use crate::surfaces::osd::reclaim::compute_osd_bottom_margin_for_edge;
use crate::surfaces::osd::stage_projection::{loc_or_def, swatch_ring_uses_light_border};
use crate::surfaces::{init_layer_window, resolve_monitor_height_px};
use crate::wayland_bridge::install_click_through_guard;

/// Constructed GTK4 widget handles owned by [`MicroOsdSurface`].
pub(super) struct OsdWidgets {
    pub window: gtk4::ApplicationWindow,
    pub pill: gtk4::Box,
    pub icon_image: gtk4::Image,
    pub swatch_dot: gtk4::DrawingArea,
    pub swatch_rgb: Rc<Cell<(f64, f64, f64)>>,
    pub title_label: gtk4::Label,
    pub level_bar: gtk4::LevelBar,
    pub value_label: gtk4::Label,
}

/// Build the click-through `niridesk-osd` layer-shell window and pill widget hierarchy.
pub(super) fn build_osd_widgets(app: &gtk4::Application, locale: UiLocale) -> OsdWidgets {
    let window = gtk4::ApplicationWindow::new(app);
    window.set_title(Some(tr(
        loc_or_def(locale),
        "NiriDesk OSD 提示",
        "NiriDesk Micro-OSD",
    )));
    init_layer_window(&window, "niridesk-osd", Layer::Overlay, KeyboardMode::None);
    install_click_through_guard(&window);

    if crate::wayland_bridge::layer_shell_supported() {
        // Ignore Left/Right rail exclusive zones so the pill stays mathematically centered on the
        // full monitor; vertical clearance above a visible Bottom rail is applied via margin.
        window.set_exclusive_zone(-1);
        window.set_anchor(Edge::Bottom, true);
        window.set_margin(
            Edge::Bottom,
            compute_osd_bottom_margin_for_edge(resolve_monitor_height_px(), DockEdge::Left, true, 0),
        );
    }

    let outer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    outer.set_halign(gtk4::Align::Center);
    outer.set_can_target(false);

    let pill = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    pill.add_css_class("nd-osd-pill");
    pill.set_size_request(248, 48);
    pill.set_halign(gtk4::Align::Center);
    pill.set_valign(gtk4::Align::Center);
    pill.set_can_target(false);
    pill.set_margin_top(0);
    pill.set_margin_bottom(0);
    pill.set_margin_start(0);
    pill.set_margin_end(0);

    let icon_image = gtk4::Image::from_icon_name("audio-volume-high-symbolic");
    icon_image.set_pixel_size(16);

    let swatch_rgb = Rc::new(Cell::new((0.22, 0.77, 0.73)));
    let swatch_dot = build_swatch_dot(&swatch_rgb);

    let mid_col = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    mid_col.set_hexpand(true);
    mid_col.set_valign(gtk4::Align::Center);

    let title_label = gtk4::Label::new(Some(tr(locale, "音频输出", "Audio Output")));
    title_label.add_css_class("nd-caption");
    title_label.set_halign(gtk4::Align::Start);
    title_label.set_ellipsize(pango::EllipsizeMode::End);
    title_label.set_single_line_mode(true);
    title_label.set_max_width_chars(28);

    let level_bar = gtk4::LevelBar::for_interval(0.0, 1.0);
    level_bar.add_css_class("nd-osd-level");
    level_bar.set_value(0.65);

    mid_col.append(&title_label);
    mid_col.append(&level_bar);

    let value_label = gtk4::Label::new(Some("65%"));
    value_label.add_css_class("nd-telemetry-value");
    value_label.add_css_class("nd-tabular");
    value_label.set_width_chars(5);
    value_label.set_xalign(1.0);
    value_label.set_halign(gtk4::Align::End);

    pill.append(&icon_image);
    pill.append(&swatch_dot);
    pill.append(&mid_col);
    pill.append(&value_label);
    outer.append(&pill);
    window.set_child(Some(&outer));

    OsdWidgets {
        window,
        pill,
        icon_image,
        swatch_dot,
        swatch_rgb,
        title_label,
        level_bar,
        value_label,
    }
}

/// Construct the circular color-picker swatch indicator whose Cairo ring adapts contrast
/// automatically against dark or light swatch fills.
fn build_swatch_dot(swatch_rgb: &Rc<Cell<(f64, f64, f64)>>) -> gtk4::DrawingArea {
    let swatch_dot = gtk4::DrawingArea::new();
    swatch_dot.set_content_width(20);
    swatch_dot.set_content_height(20);
    swatch_dot.set_visible(false);

    let rgb_ref = Rc::clone(swatch_rgb);
    swatch_dot.set_draw_func(move |_, cr, w, h| {
        let (r, g, b) = rgb_ref.get();
        let radius = (f64::from(w.min(h)) * 0.45).max(1.0);
        cr.set_source_rgb(r, g, b);
        cr.arc(
            f64::from(w) * 0.5,
            f64::from(h) * 0.5,
            radius,
            0.0,
            std::f64::consts::TAU,
        );
        let _ = cr.fill_preserve();
        cr.set_line_width(1.0);
        if swatch_ring_uses_light_border(r, g, b) {
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.35);
        } else {
            cr.set_source_rgba(0.0, 0.0, 0.0, 0.22);
        }
        let _ = cr.stroke();
    });

    swatch_dot
}

/// Re-synchronize the layer-shell bottom offset to the active monitor height and rail clearance.
pub(super) fn sync_monitor_margin(
    window: &gtk4::ApplicationWindow,
    rail_edge: DockEdge,
    rail_visible: bool,
    rail_exclusive_zone_px: i32,
) {
    if crate::wayland_bridge::layer_shell_supported() {
        window.set_margin(
            Edge::Bottom,
            compute_osd_bottom_margin_for_edge(
                resolve_monitor_height_px(),
                rail_edge,
                rail_visible,
                rail_exclusive_zone_px,
            ),
        );
    }
}

/// Populate or reset sample widgets during startup prewarm without arming hide timers or IPC.
pub(super) fn apply_prewarm_sample(surface: &MicroOsdSurface, active: bool) {
    if surface.active.get() {
        return;
    }
    if active {
        surface.swatch_dot.set_visible(false);
        surface.icon_image.set_visible(true);
        surface
            .icon_image
            .set_icon_name(Some("audio-volume-high-symbolic"));
        surface.title_label.set_text("PipeWire");
        surface.level_bar.set_visible(true);
        surface.level_bar.set_value(0.75);
        surface.value_label.set_width_chars(5);
        surface.value_label.set_text("75%");
        surface.window.set_size_request(280, 44);
    } else {
        surface.window.set_size_request(-1, -1);
    }
}
