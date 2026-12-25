//! Color swatch detail strip, Cairo preview painting, layout constants, and weak-ref-safe
//! 24-slot swatch grid population for Domain 4 sub-tab `"ocr-colors"`.
//!
//! - **What this file owns**:
//!   - Layout constants ([`SWATCH_WELL_PX`], [`SWATCH_CHIP_PX`], [`SWATCH_GRID_MIN_COLS`],
//!     [`SWATCH_GRID_MAX_COLS`], [`OCR_COLUMN_MIN_WIDTH`], [`OCR_TEXT_MIN_HEIGHT`]).
//!   - [`SwatchDetail`] and [`WeakSwatchDetail`] live readout strip (32px well + HEX + RGB).
//!   - [`paint_swatch`] Cairo renderer and [`populate_swatch_flow`] chip grid builder.
//! - **Does NOT own**: Async IPC/OCR calls (`wiring.rs`) or error/badge formatters
//!   (`copy_and_sanitize.rs`).
//! - **Lifecycle & security boundaries**: Every swatch chip click handler captures only
//!   `glib::WeakRef<gtk4::Label>` and [`WeakSwatchDetail`] (never strong `status_lbl` or strong
//!   `SwatchDetail`) to prevent GTK reference cycles. Displayed HEX/RGB strings are sanitized via
//!   [`sanitize_ocr_display_text`] while preserving valid `#RRGGBB` clipboard copies.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::PickedColorSwatch;

use super::copy_and_sanitize::{MAX_HEX_CHARS, MAX_RGB_CSS_CHARS, sanitize_ocr_display_text};
use crate::domains::{append_tile_to_grid, set_pointer};

/// Size (px) of the large color well in the detail strip.
pub(super) const SWATCH_WELL_PX: i32 = 32;
/// Size (px) of each compact swatch inside its 28px icon-only chip.
pub(super) const SWATCH_CHIP_PX: i32 = 18;
/// Swatch grid columns: 6×4 at minimum (24 slots), widening to 12×2 on roomy columns.
pub(super) const SWATCH_GRID_MIN_COLS: u32 = 6;
pub(super) const SWATCH_GRID_MAX_COLS: u32 = 12;
/// Minimum width of the OCR / color history columns before reflowing to one column.
pub(super) const OCR_COLUMN_MIN_WIDTH: i32 = 320;
/// Comfortable minimum height of the editable OCR text inset.
pub(super) const OCR_TEXT_MIN_HEIGHT: i32 = 200;

/// Live "current color" strip above the swatch grid: a 32px color well + mono HEX + RGB readout.
/// Shows the most recent pick on load and whichever swatch the user clicks afterwards.
#[derive(Clone)]
pub(super) struct SwatchDetail {
    pub(super) root: gtk4::Box,
    well: gtk4::DrawingArea,
    color: Rc<RefCell<Option<gdk4::RGBA>>>,
    hex_lbl: gtk4::Label,
    rgb_lbl: gtk4::Label,
    locale: UiLocale,
}

/// Weak-handle view of [`SwatchDetail`] safe to capture inside button clicks and async callbacks
/// without creating strong GTK reference cycles.
#[derive(Clone)]
pub(super) struct WeakSwatchDetail {
    well: glib::WeakRef<gtk4::DrawingArea>,
    color: Rc<RefCell<Option<gdk4::RGBA>>>,
    hex_lbl: glib::WeakRef<gtk4::Label>,
    rgb_lbl: glib::WeakRef<gtk4::Label>,
    locale: UiLocale,
}

impl SwatchDetail {
    pub(super) fn new(locale: UiLocale) -> Self {
        let root = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        root.add_css_class("nd-inset");

        let color: Rc<RefCell<Option<gdk4::RGBA>>> = Rc::new(RefCell::new(None));
        let well = gtk4::DrawingArea::builder()
            .content_width(SWATCH_WELL_PX)
            .content_height(SWATCH_WELL_PX)
            .valign(gtk4::Align::Center)
            .build();
        {
            let color_r = Rc::clone(&color);
            well.set_draw_func(move |_, cr, w, h| {
                paint_swatch(cr, f64::from(w), f64::from(h), *color_r.borrow());
            });
        }

        let col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
        col.set_valign(gtk4::Align::Center);
        col.set_hexpand(true);
        let hex_lbl = gtk4::Label::new(None);
        hex_lbl.add_css_class("nd-metric-sm");
        hex_lbl.add_css_class("nd-tabular");
        hex_lbl.set_halign(gtk4::Align::Start);
        let rgb_lbl = gtk4::Label::new(None);
        rgb_lbl.add_css_class("nd-caption");
        rgb_lbl.add_css_class("nd-tabular");
        rgb_lbl.set_halign(gtk4::Align::Start);
        col.append(&hex_lbl);
        col.append(&rgb_lbl);

        root.append(&well);
        root.append(&col);
        let detail = Self {
            root,
            well,
            color,
            hex_lbl,
            rgb_lbl,
            locale,
        };
        detail.show(None);
        detail
    }

    /// Produce a cycle-safe weak handle for signal handlers and async completions.
    pub(super) fn downgrade(&self) -> WeakSwatchDetail {
        WeakSwatchDetail {
            well: self.well.downgrade(),
            color: Rc::clone(&self.color),
            hex_lbl: self.hex_lbl.downgrade(),
            rgb_lbl: self.rgb_lbl.downgrade(),
            locale: self.locale,
        }
    }

    /// Display `swatch` (or a calm empty state when `None`).
    pub(super) fn show(&self, swatch: Option<&PickedColorSwatch>) {
        apply_swatch_detail(
            &self.well,
            &self.color,
            &self.hex_lbl,
            &self.rgb_lbl,
            self.locale,
            swatch,
        );
    }
}

impl WeakSwatchDetail {
    /// Display `swatch` if the underlying GTK widgets are still alive.
    pub(super) fn show(&self, swatch: Option<&PickedColorSwatch>) {
        let (Some(well), Some(hex_lbl), Some(rgb_lbl)) = (
            self.well.upgrade(),
            self.hex_lbl.upgrade(),
            self.rgb_lbl.upgrade(),
        ) else {
            return;
        };
        apply_swatch_detail(&well, &self.color, &hex_lbl, &rgb_lbl, self.locale, swatch);
    }
}

fn apply_swatch_detail(
    well: &gtk4::DrawingArea,
    color: &Rc<RefCell<Option<gdk4::RGBA>>>,
    hex_lbl: &gtk4::Label,
    rgb_lbl: &gtk4::Label,
    locale: UiLocale,
    swatch: Option<&PickedColorSwatch>,
) {
    match swatch {
        Some(s) => {
            let safe_hex = sanitize_ocr_display_text(&s.info.hex, MAX_HEX_CHARS);
            let safe_rgb = sanitize_ocr_display_text(&s.rgb_css, MAX_RGB_CSS_CHARS);
            *color.borrow_mut() = gdk4::RGBA::parse(&safe_hex).ok();
            hex_lbl.set_text(&safe_hex);
            hex_lbl.add_css_class("nd-user-content");
            rgb_lbl.set_text(&safe_rgb);
            rgb_lbl.add_css_class("nd-user-content");
        }
        None => {
            *color.borrow_mut() = None;
            hex_lbl.remove_css_class("nd-user-content");
            hex_lbl.set_text(tr(locale, "尚无取色记录", "No colors picked yet"));
            rgb_lbl.remove_css_class("nd-user-content");
            rgb_lbl.set_text(tr(
                locale,
                "点击「屏幕吸管取色」从屏幕任意位置取色",
                "Use Pick Color to sample any pixel on screen",
            ));
        }
    }
    well.queue_draw();
}

/// Fill a swatch rectangle with `rgba` (neutral grey when unknown / empty).
fn paint_swatch(cr: &gtk4::cairo::Context, w: f64, h: f64, rgba: Option<gdk4::RGBA>) {
    match rgba {
        Some(c) => cr.set_source_rgba(
            f64::from(c.red()),
            f64::from(c.green()),
            f64::from(c.blue()),
            f64::from(c.alpha()),
        ),
        None => cr.set_source_rgba(0.5, 0.5, 0.5, 0.25),
    }
    cr.rectangle(0.0, 0.0, w, h);
    let _ = cr.fill();
}

/// Rebuild the 24-slot swatch grid. Each chip button captures only weak references to `status_lbl`
/// and [`WeakSwatchDetail`] so tearing down the domain releases every GTK widget cleanly.
pub(super) fn populate_swatch_flow(
    flow: &gtk4::FlowBox,
    swatches: &[PickedColorSwatch],
    status_lbl_w: &glib::WeakRef<gtk4::Label>,
    detail_w: &WeakSwatchDetail,
    locale: UiLocale,
) {
    while let Some(c) = flow.first_child() {
        flow.remove(&c);
    }

    // Newest-first ring buffer: slot 0 is the most recent pick.
    detail_w.show(swatches.first());
    flow.set_visible(!swatches.is_empty());

    for swatch in swatches.iter().take(24) {
        // Sanitizing strips control/Bidi chars while leaving valid `#RRGGBB` verbatim for copy.
        let safe_hex = sanitize_ocr_display_text(&swatch.info.hex, MAX_HEX_CHARS);
        let btn = gtk4::Button::new();
        btn.add_css_class("nd-pill-btn");
        btn.add_css_class("icon-only");
        btn.add_css_class("nd-user-content");
        btn.set_tooltip_text(Some(&safe_hex));
        btn.update_property(&[gtk4::accessible::Property::Label(&safe_hex)]);
        set_pointer(&btn);

        let preview = gtk4::DrawingArea::builder()
            .content_width(SWATCH_CHIP_PX)
            .content_height(SWATCH_CHIP_PX)
            .halign(gtk4::Align::Center)
            .valign(gtk4::Align::Center)
            .build();
        let parsed = gdk4::RGBA::parse(&safe_hex).ok();
        preview.set_draw_func(move |_, cr, w, h| {
            paint_swatch(cr, f64::from(w), f64::from(h), parsed);
        });
        btn.set_child(Some(&preview));

        let hex_c = safe_hex;
        let st_w = status_lbl_w.clone();
        let detail_btn_w = detail_w.clone();
        let swatch_c = swatch.clone();
        btn.connect_clicked(move |_| {
            if let Some(display) = gdk4::Display::default() {
                display.clipboard().set_text(&hex_c);
            }
            detail_btn_w.show(Some(&swatch_c));
            if let Some(st_c) = st_w.upgrade() {
                let msg = match locale {
                    UiLocale::ZhCn => format!("已复制颜色代码 {hex_c}"),
                    UiLocale::EnUs => format!("Copied color {hex_c}"),
                };
                st_c.set_text(&msg);
                st_c.set_tooltip_text(Some(&msg));
            }
        });
        append_tile_to_grid(flow, &btn, 0);
    }
}
