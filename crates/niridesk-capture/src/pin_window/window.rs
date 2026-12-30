//! Borderless GTK4 floating Pin-to-Screen sticker window runtime, Cairo canvas rendering,
//! hover HUD, gestures, and keyboard shortcuts.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use cairo::{Filter, ImageSurface};
use gtk4::prelude::*;
use niridesk_design::tr;

use crate::cli::{CaptureResult, DimensionsJson};
use crate::error::CaptureError;
use crate::output::{load_image_file_to_surface, surface_to_png_bytes};
use crate::theme::CaptureTheme;

use super::actions::{build_badge_handlers, build_pin_actions, make_pin_btn};
use super::state::{
    PIN_SCALE_STEP, PinSessionCounters, PinViewState, ScanInFlightGuard, clamp_pin_scale,
    ensure_capture_prgname, pin_window_title,
};

/// Launch a floating Pin-to-Screen sticker directly from an image file on disk.
pub fn run_pin_file(path: &Path, initial: PinViewState) -> Result<CaptureResult, CaptureError> {
    run_pin_file_with_options(path, initial, true)
}

pub(crate) fn run_pin_file_with_options(
    path: &Path,
    initial: PinViewState,
    copy_text: bool,
) -> Result<CaptureResult, CaptureError> {
    let surface = load_image_file_to_surface(path)?;
    let label = path.file_name().and_then(|n| n.to_str());
    run_pin_window_with_options(surface, label, initial, copy_text)
}

/// Launch a lightweight borderless GTK4 floating Pin-to-Screen sticker window.
///
/// The process blocks inside a local GLib `MainLoop` and exits cleanly when the user presses
/// `Q` / `Esc` or clicks the close button on the hover bar.
pub fn run_pin_window(
    surface: ImageSurface,
    source_name: Option<&str>,
    initial: PinViewState,
) -> Result<CaptureResult, CaptureError> {
    run_pin_window_with_options(surface, source_name, initial, true)
}

pub(crate) fn run_pin_window_with_options(
    surface: ImageSurface,
    source_name: Option<&str>,
    initial: PinViewState,
    copy_text: bool,
) -> Result<CaptureResult, CaptureError> {
    ensure_capture_prgname();
    gtk4::init().map_err(|_| CaptureError::NoDisplay)?;
    let display = gdk4::Display::default().ok_or(CaptureError::NoDisplay)?;
    let capture_theme = CaptureTheme::load_active();
    let locale = capture_theme.locale;

    let provider = gtk4::CssProvider::new();
    provider.load_from_string(&capture_theme.build_gtk4_css());
    gtk4::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );

    let base_w = surface.width().max(1);
    let base_h = surface.height().max(1);
    let png_cache = Rc::new(surface_to_png_bytes(&surface)?);
    let view = Rc::new(RefCell::new(PinViewState::new(initial.opacity, initial.scale)));
    let (init_w, init_h) = view.borrow().window_dimensions(base_w, base_h);

    let win = gtk4::Window::new();
    win.set_decorated(false);
    win.set_resizable(true);
    win.set_title(Some(&pin_window_title(locale, source_name)));
    win.add_css_class("nd-capture-pin-window");
    win.set_default_size(init_w, init_h);
    win.set_opacity(view.borrow().opacity);

    let frame = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    frame.add_css_class("nd-capture-pin-frame");
    frame.set_overflow(gtk4::Overflow::Hidden);

    let overlay = gtk4::Overlay::new();
    overlay.set_hexpand(true);
    overlay.set_vexpand(true);

    let canvas = gtk4::DrawingArea::new();
    canvas.set_hexpand(true);
    canvas.set_vexpand(true);
    canvas.set_can_focus(true);
    canvas.set_content_width(init_w);
    canvas.set_content_height(init_h);
    canvas.set_cursor_from_name(Some("grab"));

    {
        let surf = surface.clone();
        let view_c = Rc::clone(&view);
        canvas.set_draw_func(move |_area, cr, width, height| {
            let draw_w = f64::from(width.max(1));
            let draw_h = f64::from(height.max(1));
            let sw = f64::from(surf.width().max(1));
            let sh = f64::from(surf.height().max(1));
            let scale = clamp_pin_scale(view_c.borrow().scale);

            let _ = cr.save();
            cr.scale(draw_w / sw, draw_h / sh);
            if cr.set_source_surface(&surf, 0.0, 0.0).is_ok() {
                // Keep pixel art / zoomed inspection crisp above 2×; smooth downsampling otherwise.
                let filter = if scale > 2.0 {
                    Filter::Nearest
                } else {
                    Filter::Good
                };
                cr.source().set_filter(filter);
                let _ = cr.paint();
            }
            let _ = cr.restore();
        });
    }
    overlay.set_child(Some(&canvas));

    // Transient opacity / scale / action status badge (top-center).
    let badge_label = gtk4::Label::new(None);
    badge_label.add_css_class("nd-capture-pin-badge");
    badge_label.set_halign(gtk4::Align::Center);
    badge_label.set_valign(gtk4::Align::Start);
    badge_label.set_margin_top(10);
    badge_label.set_visible(false);
    overlay.add_overlay(&badge_label);

    let badge_handlers = build_badge_handlers(&badge_label);
    let show_badge = Rc::clone(&badge_handlers.show);
    let scan_guard = ScanInFlightGuard::new();
    let scan_buttons: Rc<RefCell<Vec<glib::WeakRef<gtk4::Button>>>> =
        Rc::new(RefCell::new(Vec::new()));
    let set_scan_buttons_sensitive: Rc<dyn Fn(bool)> = {
        let btns = Rc::clone(&scan_buttons);
        Rc::new(move |sensitive: bool| {
            for weak in btns.borrow().iter() {
                if let Some(b) = weak.upgrade() {
                    b.set_sensitive(sensitive);
                }
            }
        })
    };
    {
        let cancel_badge = Rc::clone(&badge_handlers.cancel);
        let btns_destroy = Rc::clone(&scan_buttons);
        win.connect_destroy(move |_| {
            cancel_badge();
            btns_destroy.borrow_mut().clear();
        });
    }

    // Subtle hover-only control bar (bottom-center).
    let hud_revealer = gtk4::Revealer::new();
    hud_revealer.set_transition_type(gtk4::RevealerTransitionType::Crossfade);
    hud_revealer.set_transition_duration(140);
    hud_revealer.set_reveal_child(false);
    hud_revealer.set_halign(gtk4::Align::Center);
    hud_revealer.set_valign(gtk4::Align::End);
    hud_revealer.set_margin_bottom(10);

    let hud_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    hud_bar.add_css_class("nd-capture-pin-hud");

    let main_loop = glib::MainLoop::new(None, false);
    let outcome: Rc<RefCell<PinSessionCounters>> = Rc::new(RefCell::new(PinSessionCounters::default()));

    let actions = build_pin_actions(
        locale,
        &png_cache,
        &badge_handlers,
        copy_text,
        &outcome,
        scan_guard,
        set_scan_buttons_sensitive,
    );

    let scale_btn = gtk4::Button::with_label(&view.borrow().scale_label());
    scale_btn.add_css_class("nd-capture-pin-btn");
    scale_btn.set_cursor_from_name(Some("pointer"));
    scale_btn.set_tooltip_text(Some(tr(
        locale,
        "重置缩放为原始大小",
        "Reset zoom to 1.0× (0)",
    )));

    let apply_scale = {
        let win_c = win.downgrade();
        let canvas_c = canvas.downgrade();
        let view_c = Rc::clone(&view);
        let scale_btn_c = scale_btn.downgrade();
        let badge = Rc::clone(&show_badge);
        Rc::new(move |new_scale: f64| {
            let (w, h, label) = {
                let mut v = view_c.borrow_mut();
                v.scale = clamp_pin_scale(new_scale);
                let (nw, nh) = v.window_dimensions(base_w, base_h);
                (nw, nh, v.scale_label())
            };
            if let Some(canvas_c) = canvas_c.upgrade() {
                canvas_c.set_content_width(w);
                canvas_c.set_content_height(h);
                canvas_c.queue_draw();
            }
            if let Some(win_c) = win_c.upgrade() {
                win_c.set_default_size(w, h);
            }
            if let Some(scale_btn_c) = scale_btn_c.upgrade() {
                scale_btn_c.set_label(&label);
            }
            badge(&label);
        })
    };

    {
        let apply_c = Rc::clone(&apply_scale);
        scale_btn.connect_clicked(move |_| apply_c(1.0));
    }

    let do_close = {
        let win_c = win.downgrade();
        let loop_c = main_loop.clone();
        Rc::new(move || {
            if let Some(win_c) = win_c.upgrade() {
                win_c.close();
            }
            loop_c.quit();
        })
    };

    let copy_btn = make_pin_btn(
        tr(locale, "复制", "Copy"),
        tr(locale, "复制图片 (Ctrl+C)", "Copy PNG (C)"),
    );
    {
        let f = Rc::clone(&actions.do_copy);
        copy_btn.connect_clicked(move |_| f());
    }

    let save_btn = make_pin_btn(
        tr(locale, "保存", "Save"),
        tr(locale, "保存图片 (Ctrl+S)", "Save PNG (S)"),
    );
    {
        let f = Rc::clone(&actions.do_save);
        save_btn.connect_clicked(move |_| f());
    }

    let ocr_btn = make_pin_btn(
        "OCR",
        tr(locale, "离线文字识别 (Ctrl+O)", "Offline OCR (O)"),
    );
    {
        let f = Rc::clone(&actions.do_ocr);
        ocr_btn.connect_clicked(move |_| f());
    }

    let qr_btn = make_pin_btn(
        tr(locale, "扫码", "QR"),
        tr(locale, "扫描二维码并复制 (Ctrl+R)", "Scan QR & copy (R)"),
    );
    {
        let f = Rc::clone(&actions.do_qr);
        qr_btn.connect_clicked(move |_| f());
    }
    scan_buttons.borrow_mut().push(ocr_btn.downgrade());
    scan_buttons.borrow_mut().push(qr_btn.downgrade());

    let close_btn = make_pin_btn(
        "✕",
        tr(locale, "关闭贴图 (Esc)", "Close sticker (Q / Esc)"),
    );
    close_btn.add_css_class("danger");
    {
        let f = Rc::clone(&do_close);
        close_btn.connect_clicked(move |_| f());
    }

    hud_bar.append(&copy_btn);
    hud_bar.append(&save_btn);
    hud_bar.append(&ocr_btn);
    hud_bar.append(&qr_btn);
    hud_bar.append(&scale_btn);
    hud_bar.append(&close_btn);
    hud_revealer.set_child(Some(&hud_bar));
    overlay.add_overlay(&hud_revealer);

    // Reveal hover control bar smoothly when pointer enters the sticker; hide on leave.
    let motion = gtk4::EventControllerMotion::new();
    {
        let rev = hud_revealer.downgrade();
        motion.connect_enter(move |_, _, _| {
            if let Some(rev) = rev.upgrade() {
                rev.set_reveal_child(true);
            }
        });
    }
    {
        let rev = hud_revealer.downgrade();
        motion.connect_leave(move |_| {
            if let Some(rev) = rev.upgrade() {
                rev.set_reveal_child(false);
            }
        });
    }
    overlay.add_controller(motion);

    // Smooth borderless drag-to-move via GTK4 `GestureDrag` -> `gdk4::Toplevel::begin_move`.
    let drag = gtk4::GestureDrag::new();
    drag.set_button(1);
    {
        let win_c = win.downgrade();
        let canvas_c = canvas.downgrade();
        drag.connect_drag_begin(move |gesture, sx, sy| {
            if !sx.is_finite() || !sy.is_finite() {
                return;
            }
            let (Some(win_c), Some(canvas_c)) = (win_c.upgrade(), canvas_c.upgrade()) else {
                return;
            };
            let Some(surface) = win_c.surface() else {
                return;
            };
            let Ok(toplevel) = surface.downcast::<gdk4::Toplevel>() else {
                return;
            };
            let (win_x, win_y) = canvas_c
                .compute_point(&win_c, &gtk4::graphene::Point::new(sx as f32, sy as f32))
                .map(|p| (f64::from(p.x()), f64::from(p.y())))
                .filter(|(x, y)| x.is_finite() && y.is_finite())
                .unwrap_or((sx, sy));
            let timestamp = gesture.current_event_time();
            let device = gesture.current_event_device().or_else(|| {
                gdk4::Display::default()
                    .and_then(|d| d.default_seat())
                    .and_then(|s| s.pointer())
            });
            if let Some(dev) = device {
                toplevel.begin_move(&dev, 1, win_x, win_y, timestamp);
            }
        });
    }
    canvas.add_controller(drag);

    // Double-click runs offline OCR and copies recognized text.
    let dbl_click = gtk4::GestureClick::new();
    dbl_click.set_button(1);
    {
        let ocr_c = Rc::clone(&actions.do_ocr);
        dbl_click.connect_pressed(move |_g, n_press, _, _| {
            if n_press == 2 {
                ocr_c();
            }
        });
    }
    canvas.add_controller(dbl_click);

    // Scroll wheel adjusts opacity (`0.25..=1.00`); `Ctrl+Scroll` adjusts zoom scale (`0.25..=4.00`).
    let scroll = gtk4::EventControllerScroll::new(gtk4::EventControllerScrollFlags::VERTICAL);
    {
        let win_c = win.downgrade();
        let view_c = Rc::clone(&view);
        let apply_c = Rc::clone(&apply_scale);
        let badge = Rc::clone(&show_badge);
        scroll.connect_scroll(move |ctrl, _dx, dy| {
            if !dy.is_finite() || dy.abs() < f64::EPSILON {
                return glib::Propagation::Proceed;
            }
            let step = if dy < 0.0 { 1.0 } else { -1.0 };
            let mods = ctrl.current_event_state();
            if mods.contains(gdk4::ModifierType::CONTROL_MASK) {
                let next_scale = clamp_pin_scale(view_c.borrow().scale + step * PIN_SCALE_STEP);
                apply_c(next_scale);
            } else {
                let (next_opacity, label) = {
                    let mut v = view_c.borrow_mut();
                    let op = v.step_opacity(step);
                    (op, v.opacity_label())
                };
                if let Some(win_c) = win_c.upgrade() {
                    win_c.set_opacity(next_opacity);
                }
                badge(&label);
            }
            glib::Propagation::Stop
        });
    }
    overlay.add_controller(scroll);

    // Keyboard shortcuts: `+`/`-`/`0`, `C`/`Ctrl+C`, `S`/`Ctrl+S`, `O`/`Ctrl+O`, `R`/`Ctrl+R`, `Q`/`Esc`.
    let key_ctrl = gtk4::EventControllerKey::new();
    {
        let view_c = Rc::clone(&view);
        let apply_c = Rc::clone(&apply_scale);
        let copy_c = actions.do_copy;
        let save_c = actions.do_save;
        let ocr_c = actions.do_ocr;
        let qr_c = actions.do_qr;
        let close_c = do_close;

        key_ctrl.connect_key_pressed(move |_ctrl, keyval, _keycode, _mods| match keyval {
            gdk4::Key::Escape | gdk4::Key::q | gdk4::Key::Q => {
                close_c();
                glib::Propagation::Stop
            }
            gdk4::Key::plus | gdk4::Key::equal | gdk4::Key::KP_Add => {
                let next = clamp_pin_scale(view_c.borrow().scale + PIN_SCALE_STEP);
                apply_c(next);
                glib::Propagation::Stop
            }
            gdk4::Key::minus | gdk4::Key::KP_Subtract => {
                let next = clamp_pin_scale(view_c.borrow().scale - PIN_SCALE_STEP);
                apply_c(next);
                glib::Propagation::Stop
            }
            gdk4::Key::_0 | gdk4::Key::KP_0 => {
                apply_c(1.0);
                glib::Propagation::Stop
            }
            gdk4::Key::c | gdk4::Key::C => {
                copy_c();
                glib::Propagation::Stop
            }
            gdk4::Key::s | gdk4::Key::S => {
                save_c();
                glib::Propagation::Stop
            }
            gdk4::Key::o | gdk4::Key::O => {
                ocr_c();
                glib::Propagation::Stop
            }
            gdk4::Key::r | gdk4::Key::R => {
                qr_c();
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        });
    }
    win.add_controller(key_ctrl);

    {
        let loop_c = main_loop.clone();
        win.connect_close_request(move |_| {
            loop_c.quit();
            glib::Propagation::Proceed
        });
    }

    frame.append(&overlay);
    win.set_child(Some(&frame));
    win.present();
    canvas.grab_focus();
    main_loop.run();

    let final_counters = outcome.borrow().clone();
    Ok(CaptureResult {
        mode: "pin".into(),
        geometry: None,
        physical_size: Some(DimensionsJson {
            width: base_w as u32,
            height: base_h as u32,
        }),
        saved_path: final_counters.saved_path,
        copied_image: final_counters.copied_image,
        ocr_text: final_counters.ocr_text,
        ocr_language: final_counters.ocr_language,
        copied_ocr_text: final_counters.copied_ocr_text,
        qr_text: final_counters.qr_text,
        qr_kind: final_counters.qr_kind,
        qr_summary: final_counters.qr_summary,
        copied_qr_text: final_counters.copied_qr_text,
        pinned: true,
        annotations_count: 0,
        cancelled: false,
    })
}
