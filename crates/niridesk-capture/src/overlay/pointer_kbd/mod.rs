//! Pointer motion/drag/right-click gestures, keyboard shortcuts, draw callback,
//! and WM close request handling for the interactive capture overlay.
//!
//! Decomposed into cohesive submodules:
//! - `pointer_drag`: Non-finite-guarded motion/drag/right-click controllers with weak widget refs.
//! - `keyboard`: Keyboard shortcut dispatcher (Esc/undo/redo/tools/Alt) with weak widget refs.
//! - `tests`: Text-box origin clamping and callout radius non-finite guard tests.
//!
//! Does NOT build GTK toolbar widgets (`toolbar/`) or run deferred post-close exports (`ui_driver.rs`).

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;

use super::canvas_render::draw_overlay_frame;
use super::state::CaptureSessionState;
use super::toolbar::OverlayToolbarHandles;
use crate::theme::CaptureTheme;

mod keyboard;
mod pointer_drag;

#[cfg(test)]
mod tests;

pub(super) const MAX_FREEHAND_POINTS: usize = 4096;

pub(super) fn is_finite_pair(x: f64, y: f64) -> bool {
    x.is_finite() && y.is_finite()
}

pub(super) fn clamp_text_box_origin(sx: f64, sy: f64, w: f64, h: f64) -> (i32, i32) {
    let safe_w = if w.is_finite() && w > 0.0 { w } else { 320.0 };
    let safe_h = if h.is_finite() && h > 0.0 { h } else { 240.0 };
    let max_x = (safe_w as i32).saturating_sub(260).max(12);
    let max_y = (safe_h as i32).saturating_sub(64).max(12);
    let safe_sx = if sx.is_finite() { sx.round() as i32 } else { 12 };
    let safe_sy = if sy.is_finite() { sy.round() as i32 } else { 12 };
    (safe_sx.clamp(12, max_x), safe_sy.clamp(12, max_y))
}

pub(super) fn compute_callout_radius(stroke_width: f64) -> f64 {
    let w = if stroke_width.is_finite() {
        stroke_width
    } else {
        4.0
    };
    (w * 1.4 + 10.0).clamp(13.0, 24.0)
}

pub(super) fn attach_overlay_controllers(
    win: &gtk4::Window,
    state: &Rc<RefCell<CaptureSessionState>>,
    capture_theme: &CaptureTheme,
    main_loop: &glib::MainLoop,
    ui: &OverlayToolbarHandles,
) {
    // DrawingArea render callback.
    {
        let st_c = Rc::clone(state);
        let theme_c = capture_theme.clone();
        ui.canvas.set_draw_func(move |_area, cr, width, height| {
            let st = st_c.borrow();
            let _ = draw_overlay_frame(cr, &st, &theme_c, f64::from(width), f64::from(height));
        });
    }

    pointer_drag::attach_pointer_and_drag_controllers(win, state, main_loop, ui);
    keyboard::attach_keyboard_and_close_controllers(win, state, capture_theme.is_zh(), main_loop, ui);
}
