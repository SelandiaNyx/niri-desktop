//! Lightweight borderless GTK4 Pin-to-Screen floating sticker window (`selandia-capture pin
//! <FILE>`, `--pin` flag on capture commands, and toolbar "Pin / 贴图" action).
//!
//! Responsibilities:
//! - Present a captured or loaded Cairo `ImageSurface` as a clean borderless floating sticker with
//!   `0.00 MiB` resident daemon overhead (process exits completely on `Q` / `Esc` / close).
//! - Provide pure, unit-testable `PinViewState` math for opacity (`0.25..=1.00`) and zoom scale
//!   (`0.25..=4.00`, `0` resets to `1.0×`).
//! - Support smooth Wayland drag-to-move (`GestureDrag` -> `gdk4::Toplevel::begin_move`), plain
//!   scroll wheel opacity adjustment, `Ctrl+Scroll` / `+` / `-` / `0` scaling, `C` / `Ctrl+C` copy
//!   PNG, `S` / `Ctrl+S` save PNG, `O` / `Ctrl+O` / double-click offline Tesseract OCR, `R` /
//!   `Ctrl+R` offline QR/barcode scan, and `Q` / `Esc` close.
//! - Render a subtle hover-only floating control bar with strict single-language (`zh_CN` / `en_US`)
//!   copy via `selandia_design::tr` and GTK 4.12 flattened CSS via `CaptureTheme::build_gtk4_css`.
//!
//! Non-responsibilities & Safety Boundaries:
//! - Uses GTK 4.12 API floor only; zero `var(--*)` / `color-mix()` / `:root` / `@media` CSS.
//! - Never auto-opens URLs returned by QR scanning.
//! - Never spawns a background daemon or modifies compositor config files.
//! - Calls `glib::set_prgname(Some("selandia-capture"))` before `gtk4::init()` so Wayland
//!   `app_id` matches Niri floating window rules even when invoked through a renamed symlink.
//! - Runs OCR and QR subprocesses strictly off the GTK main thread via `gio::spawn_blocking` with
//!   an RAII [`ScanInFlightGuard`] so clicking OCR/QR never freezes dragging or close shortcuts.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use cairo::{Filter, ImageSurface};
use gtk4::prelude::*;
use selandia_design::{UiLocale, tr};

use crate::cli::{CaptureResult, DimensionsJson, PinArgs};
use crate::error::CaptureError;
use crate::output::{
    copy_png_to_clipboard, default_screenshots_dir, load_image_file_to_surface,
    run_ocr_on_png_bytes, surface_to_png_bytes, unique_screenshot_path, write_bytes_atomic,
};
use crate::qr_scan::{format_qr_error_toast, format_qr_result_toast, scan_png_bytes_for_qr};
use crate::theme::CaptureTheme;

/// Explicit Wayland `app_id` / GLib `prgname` matching `niri/conf/windows.kdl` floating rules.
pub const CAPTURE_PRGNAME: &str = "selandia-capture";

/// Set GLib `prgname` explicitly to [`CAPTURE_PRGNAME`] before `gtk4::init()` so Niri floating
/// window rules match reliably even when `selandia-capture` is invoked via a symlink or wrapper.
pub fn ensure_capture_prgname() {
    if glib::prgname().as_deref() != Some(CAPTURE_PRGNAME) {
        glib::set_prgname(Some(CAPTURE_PRGNAME));
    }
}

/// Thread-safe RAII in-flight guard preventing overlapping async OCR/QR worker invocations.
#[derive(Debug, Clone, Default)]
pub struct ScanInFlightGuard {
    busy: Arc<AtomicBool>,
}

/// RAII token that clears [`ScanInFlightGuard`] automatically on drop (including early returns).
pub struct ScanInFlightPermit {
    busy: Arc<AtomicBool>,
}

impl ScanInFlightGuard {
    /// Create an idle guard (`is_busy() == false`).
    pub fn new() -> Self {
        Self::default()
    }

    /// Return `true` when an async OCR/QR scan is currently running.
    pub fn is_busy(&self) -> bool {
        self.busy.load(Ordering::Acquire)
    }

    /// Attempt to acquire the single active scan slot without blocking.
    pub fn try_acquire(&self) -> Option<ScanInFlightPermit> {
        if self
            .busy
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            Some(ScanInFlightPermit {
                busy: Arc::clone(&self.busy),
            })
        } else {
            None
        }
    }
}

impl Drop for ScanInFlightPermit {
    fn drop(&mut self) {
        self.busy.store(false, Ordering::Release);
    }
}

/// Minimum floating sticker opacity (`25%`).
pub const PIN_OPACITY_MIN: f64 = 0.25;
/// Maximum floating sticker opacity (`100%`).
pub const PIN_OPACITY_MAX: f64 = 1.00;
/// Opacity step per scroll wheel notch (`5%`).
pub const PIN_OPACITY_STEP: f64 = 0.05;

/// Minimum floating sticker scale factor (`0.25×`).
pub const PIN_SCALE_MIN: f64 = 0.25;
/// Maximum floating sticker scale factor (`4.00×`).
pub const PIN_SCALE_MAX: f64 = 4.00;
/// Scale step per zoom tick (`0.10×`).
pub const PIN_SCALE_STEP: f64 = 0.10;

/// Minimum logical window edge length in pixels so tiny stickers remain draggable.
const PIN_MIN_WINDOW_PX: i32 = 96;
/// Maximum initial logical window edge length before clamping (prevents covering full 4K screen).
const PIN_MAX_WINDOW_PX: i32 = 3840;

/// Pure, unit-testable state model for Pin-to-Screen opacity and zoom scale.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PinViewState {
    pub opacity: f64,
    pub scale: f64,
}

impl Default for PinViewState {
    fn default() -> Self {
        Self {
            opacity: PIN_OPACITY_MAX,
            scale: 1.0,
        }
    }
}

impl PinViewState {
    /// Build a sanitized `PinViewState` from arbitrary opacity/scale inputs.
    pub fn new(opacity: f64, scale: f64) -> Self {
        Self {
            opacity: clamp_pin_opacity(opacity),
            scale: clamp_pin_scale(scale),
        }
    }

    /// Build initial view state from CLI `PinArgs` (permille integers -> clamped floats).
    pub fn from_args(args: &PinArgs) -> Self {
        let opacity = args
            .opacity_milli
            .map_or(PIN_OPACITY_MAX, |m| f64::from(m) / 1000.0);
        let scale = args.scale_milli.map_or(1.0, |m| f64::from(m) / 1000.0);
        Self::new(opacity, scale)
    }

    /// Adjust opacity by `delta_steps` notches (positive raises opacity toward `1.00`).
    pub fn step_opacity(&mut self, delta_steps: f64) -> f64 {
        self.opacity = clamp_pin_opacity(self.opacity + delta_steps * PIN_OPACITY_STEP);
        self.opacity
    }

    /// Adjust zoom scale by `delta_steps` ticks (positive zooms in toward `4.00×`).
    pub fn step_scale(&mut self, delta_steps: f64) -> f64 {
        self.scale = clamp_pin_scale(self.scale + delta_steps * PIN_SCALE_STEP);
        self.scale
    }

    /// Reset zoom scale to exact `1.0×`.
    pub fn reset_scale(&mut self) -> f64 {
        self.scale = 1.0;
        self.scale
    }

    /// Compute clamped GTK window dimensions `(width, height)` for a base image size.
    pub fn window_dimensions(&self, base_w: i32, base_h: i32) -> (i32, i32) {
        let w = (f64::from(base_w.max(1)) * self.scale)
            .round()
            .clamp(f64::from(PIN_MIN_WINDOW_PX), f64::from(PIN_MAX_WINDOW_PX)) as i32;
        let h = (f64::from(base_h.max(1)) * self.scale)
            .round()
            .clamp(f64::from(PIN_MIN_WINDOW_PX), f64::from(PIN_MAX_WINDOW_PX)) as i32;
        (w, h)
    }

    /// Formatted tabular opacity readout (e.g. `"85%"`).
    pub fn opacity_label(&self) -> String {
        format!("{}%", (self.opacity * 100.0).round() as i32)
    }

    /// Formatted tabular scale readout (e.g. `"1.25×"` or `"1.0×"`).
    pub fn scale_label(&self) -> String {
        let pct = (self.scale * 100.0).round() as i32;
        if pct % 10 == 0 {
            format!("{:.1}×", f64::from(pct) / 100.0)
        } else {
            format!("{:.2}×", f64::from(pct) / 100.0)
        }
    }
}

/// Clamp floating sticker opacity strictly to `[0.25, 1.00]`, mapping non-finite values to `1.00`.
pub fn clamp_pin_opacity(value: f64) -> f64 {
    if !value.is_finite() {
        return PIN_OPACITY_MAX;
    }
    value.clamp(PIN_OPACITY_MIN, PIN_OPACITY_MAX)
}

/// Clamp floating sticker zoom scale strictly to `[0.25, 4.00]`, mapping non-finite values to `1.00`.
pub fn clamp_pin_scale(value: f64) -> f64 {
    if !value.is_finite() {
        return 1.0;
    }
    value.clamp(PIN_SCALE_MIN, PIN_SCALE_MAX)
}

/// Parse a CLI opacity argument such as `"0.75"` or `"75%"` into clamped permille (`250..=1000`).
pub fn parse_opacity_milli(raw: &str) -> Result<u16, CaptureError> {
    let trimmed = raw.trim();
    let parsed = if let Some(pct) = trimmed.strip_suffix('%') {
        pct.trim()
            .parse::<f64>()
            .map(|v| v / 100.0)
            .map_err(|_| CaptureError::Cli(format!("invalid --opacity value '{raw}'")))?
    } else {
        trimmed
            .parse::<f64>()
            .map_err(|_| CaptureError::Cli(format!("invalid --opacity value '{raw}'")))?
    };
    if !parsed.is_finite() {
        return Err(CaptureError::Cli(format!("invalid --opacity value '{raw}'")));
    }
    Ok((clamp_pin_opacity(parsed) * 1000.0).round() as u16)
}

/// Parse a CLI scale argument such as `"1.5"` or `"150%"` into clamped permille (`250..=4000`).
pub fn parse_scale_milli(raw: &str) -> Result<u16, CaptureError> {
    let trimmed = raw.trim();
    let parsed = if let Some(pct) = trimmed.strip_suffix('%') {
        pct.trim()
            .parse::<f64>()
            .map(|v| v / 100.0)
            .map_err(|_| CaptureError::Cli(format!("invalid --scale value '{raw}'")))?
    } else {
        trimmed
            .parse::<f64>()
            .map_err(|_| CaptureError::Cli(format!("invalid --scale value '{raw}'")))?
    };
    if !parsed.is_finite() {
        return Err(CaptureError::Cli(format!("invalid --scale value '{raw}'")));
    }
    Ok((clamp_pin_scale(parsed) * 1000.0).round() as u16)
}

/// Launch a floating Pin-to-Screen sticker directly from an image file on disk.
pub fn run_pin_file(path: &Path, initial: PinViewState) -> Result<CaptureResult, CaptureError> {
    let surface = load_image_file_to_surface(path)?;
    let label = path.file_name().and_then(|n| n.to_str());
    run_pin_window(surface, label, initial)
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
    win.add_css_class("nyx-capture-pin-window");
    win.set_default_size(init_w, init_h);
    win.set_opacity(view.borrow().opacity);

    let frame = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    frame.add_css_class("nyx-capture-pin-frame");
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
            let scale = view_c.borrow().scale;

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
    badge_label.add_css_class("nyx-capture-pin-badge");
    badge_label.set_halign(gtk4::Align::Center);
    badge_label.set_valign(gtk4::Align::Start);
    badge_label.set_margin_top(10);
    badge_label.set_visible(false);
    overlay.add_overlay(&badge_label);

    let toast_gen = Rc::new(Cell::new(0_u64));
    let show_badge_sticky = {
        let lbl = badge_label.clone();
        let seq = Rc::clone(&toast_gen);
        Rc::new(move |msg: &str| {
            // Bump generation so any earlier auto-hide timer cannot clear the sticky status badge.
            let ticket = seq.get().wrapping_add(1);
            seq.set(ticket);
            lbl.set_text(msg);
            lbl.set_visible(true);
        })
    };
    let show_badge = {
        let lbl = badge_label.clone();
        let seq = Rc::clone(&toast_gen);
        Rc::new(move |msg: &str| {
            let ticket = seq.get().wrapping_add(1);
            seq.set(ticket);
            lbl.set_text(msg);
            lbl.set_visible(true);
            let lbl_hide = lbl.clone();
            let seq_hide = Rc::clone(&seq);
            glib::timeout_add_local_once(Duration::from_millis(1600), move || {
                if seq_hide.get() == ticket {
                    lbl_hide.set_visible(false);
                }
            });
        })
    };
    let scan_guard = ScanInFlightGuard::new();
    let scan_buttons: Rc<RefCell<Vec<gtk4::Button>>> = Rc::new(RefCell::new(Vec::new()));
    let set_scan_buttons_sensitive = {
        let btns = Rc::clone(&scan_buttons);
        Rc::new(move |sensitive: bool| {
            for b in btns.borrow().iter() {
                b.set_sensitive(sensitive);
            }
        })
    };

    // Subtle hover-only control bar (bottom-center).
    let hud_revealer = gtk4::Revealer::new();
    hud_revealer.set_transition_type(gtk4::RevealerTransitionType::Crossfade);
    hud_revealer.set_transition_duration(140);
    hud_revealer.set_reveal_child(false);
    hud_revealer.set_halign(gtk4::Align::Center);
    hud_revealer.set_valign(gtk4::Align::End);
    hud_revealer.set_margin_bottom(10);

    let hud_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    hud_bar.add_css_class("nyx-capture-pin-hud");

    let main_loop = glib::MainLoop::new(None, false);
    let outcome: Rc<RefCell<PinSessionCounters>> = Rc::new(RefCell::new(PinSessionCounters::default()));

    // Shared actions used by both keyboard shortcuts and hover buttons.
    let do_copy = {
        let bytes = Rc::clone(&png_cache);
        let badge = Rc::clone(&show_badge);
        let counters = Rc::clone(&outcome);
        Rc::new(move || match copy_png_to_clipboard(&bytes) {
            Ok(()) => {
                counters.borrow_mut().copied_image = true;
                badge(tr(locale, "已复制图片", "Image copied"));
            }
            Err(_) => {
                badge(tr(locale, "剪贴板不可用", "Clipboard unavailable"));
            }
        })
    };

    let do_save = {
        let bytes = Rc::clone(&png_cache);
        let badge = Rc::clone(&show_badge);
        let counters = Rc::clone(&outcome);
        Rc::new(move || {
            let dir = default_screenshots_dir();
            if dir.as_os_str().is_empty() {
                badge(tr(locale, "无可用保存目录", "No save directory available"));
                return;
            }
            let target = unique_screenshot_path(&dir);
            match write_bytes_atomic(&target, &bytes) {
                Ok(saved) => {
                    counters.borrow_mut().saved_path = Some(saved);
                    badge(tr(locale, "已保存图片", "Image saved"));
                }
                Err(_) => {
                    badge(tr(locale, "保存失败", "Save failed"));
                }
            }
        })
    };

    let do_ocr = {
        let bytes = Rc::clone(&png_cache);
        let badge = Rc::clone(&show_badge);
        let badge_sticky = Rc::clone(&show_badge_sticky);
        let counters = Rc::clone(&outcome);
        let guard = scan_guard.clone();
        let set_btns = Rc::clone(&set_scan_buttons_sensitive);
        Rc::new(move || {
            let Some(permit) = guard.try_acquire() else {
                badge(tr(locale, "正在识别，请稍候…", "Scanning, please wait..."));
                return;
            };
            set_btns(false);
            badge_sticky(tr(locale, "识别中…", "Scanning..."));
            let png_owned = bytes.as_ref().clone();
            let badge_done = Rc::clone(&badge);
            let counters_done = Rc::clone(&counters);
            let set_btns_done = Rc::clone(&set_btns);
            glib::MainContext::default().spawn_local(async move {
                let res = gio::spawn_blocking(move || run_ocr_on_png_bytes(&png_owned, None, true))
                    .await;
                drop(permit);
                set_btns_done(true);
                match res {
                    Ok(Ok(ocr)) => {
                        let count = ocr.text.chars().count();
                        {
                            let mut c = counters_done.borrow_mut();
                            c.copied_ocr_text |= ocr.copied_to_clipboard;
                            c.ocr_language = Some(ocr.language_used.clone());
                            c.ocr_text = Some(ocr.text);
                        }
                        let msg = if count == 0 {
                            tr(locale, "未识别到文字", "No text recognized").to_string()
                        } else if ocr.copied_to_clipboard {
                            match locale {
                                UiLocale::ZhCn => format!("已复制 {count} 字"),
                                UiLocale::EnUs => format!("Copied {count} chars"),
                            }
                        } else {
                            match locale {
                                UiLocale::ZhCn => format!("已识别 {count} 字，剪贴板不可用"),
                                UiLocale::EnUs => {
                                    format!("Recognized {count} chars (clipboard unavailable)")
                                }
                            }
                        };
                        badge_done(&msg);
                    }
                    Ok(Err(CaptureError::MissingTool(_))) => {
                        badge_done(tr(locale, "未检测到识字组件", "OCR tool not installed"));
                    }
                    Ok(Err(_)) | Err(_) => {
                        badge_done(tr(locale, "文字识别失败", "OCR failed"));
                    }
                }
            });
        })
    };

    let do_qr = {
        let bytes = Rc::clone(&png_cache);
        let badge = Rc::clone(&show_badge);
        let badge_sticky = Rc::clone(&show_badge_sticky);
        let counters = Rc::clone(&outcome);
        let guard = scan_guard;
        let set_btns = set_scan_buttons_sensitive;
        Rc::new(move || {
            let Some(permit) = guard.try_acquire() else {
                badge(tr(locale, "正在识别，请稍候…", "Scanning, please wait..."));
                return;
            };
            set_btns(false);
            badge_sticky(tr(locale, "扫码中…", "Scanning..."));
            let png_owned = bytes.as_ref().clone();
            let badge_done = Rc::clone(&badge);
            let counters_done = Rc::clone(&counters);
            let set_btns_done = Rc::clone(&set_btns);
            glib::MainContext::default().spawn_local(async move {
                let res = gio::spawn_blocking(move || scan_png_bytes_for_qr(&png_owned, true)).await;
                drop(permit);
                set_btns_done(true);
                match res {
                    Ok(Ok(qr)) => {
                        if let Some(primary) = qr.primary() {
                            let mut c = counters_done.borrow_mut();
                            c.qr_text = Some(primary.preferred_copy_text().to_string());
                            c.qr_kind = Some(primary.kind_slug().to_string());
                            c.qr_summary = Some(primary.summary(locale));
                            c.copied_qr_text |= qr.copied_to_clipboard;
                        }
                        badge_done(&format_qr_result_toast(locale, &qr));
                    }
                    Ok(Err(err)) => {
                        badge_done(&format_qr_error_toast(locale, &err));
                    }
                    Err(_) => {
                        badge_done(&format_qr_error_toast(
                            locale,
                            &CaptureError::CommandFailed("worker aborted".into()),
                        ));
                    }
                }
            });
        })
    };

    let scale_btn = gtk4::Button::with_label(&view.borrow().scale_label());
    scale_btn.add_css_class("nyx-capture-pin-btn");
    scale_btn.set_cursor_from_name(Some("pointer"));
    scale_btn.set_tooltip_text(Some(tr(
        locale,
        "重置缩放为原始大小",
        "Reset zoom to 1.0× (0)",
    )));

    let apply_scale = {
        let win_c = win.clone();
        let canvas_c = canvas.clone();
        let view_c = Rc::clone(&view);
        let scale_btn_c = scale_btn.clone();
        let badge = Rc::clone(&show_badge);
        Rc::new(move |new_scale: f64| {
            let (w, h, label) = {
                let mut v = view_c.borrow_mut();
                v.scale = clamp_pin_scale(new_scale);
                let (nw, nh) = v.window_dimensions(base_w, base_h);
                (nw, nh, v.scale_label())
            };
            canvas_c.set_content_width(w);
            canvas_c.set_content_height(h);
            win_c.set_default_size(w, h);
            scale_btn_c.set_label(&label);
            canvas_c.queue_draw();
            badge(&label);
        })
    };

    {
        let apply_c = Rc::clone(&apply_scale);
        scale_btn.connect_clicked(move |_| apply_c(1.0));
    }

    let do_close = {
        let win_c = win.clone();
        let loop_c = main_loop.clone();
        Rc::new(move || {
            win_c.close();
            loop_c.quit();
        })
    };

    let copy_btn = make_pin_btn(
        tr(locale, "复制", "Copy"),
        tr(locale, "复制图片 (Ctrl+C)", "Copy PNG (C)"),
    );
    {
        let f = Rc::clone(&do_copy);
        copy_btn.connect_clicked(move |_| f());
    }

    let save_btn = make_pin_btn(
        tr(locale, "保存", "Save"),
        tr(locale, "保存图片 (Ctrl+S)", "Save PNG (S)"),
    );
    {
        let f = Rc::clone(&do_save);
        save_btn.connect_clicked(move |_| f());
    }

    let ocr_btn = make_pin_btn(
        "OCR",
        tr(locale, "离线文字识别 (Ctrl+O)", "Offline OCR (O)"),
    );
    {
        let f = Rc::clone(&do_ocr);
        ocr_btn.connect_clicked(move |_| f());
    }

    let qr_btn = make_pin_btn(
        tr(locale, "扫码", "QR"),
        tr(locale, "扫描二维码并复制 (Ctrl+R)", "Scan QR & copy (R)"),
    );
    {
        let f = Rc::clone(&do_qr);
        qr_btn.connect_clicked(move |_| f());
    }
    scan_buttons.borrow_mut().push(ocr_btn.clone());
    scan_buttons.borrow_mut().push(qr_btn.clone());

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
        let rev = hud_revealer.clone();
        motion.connect_enter(move |_, _, _| rev.set_reveal_child(true));
    }
    {
        let rev = hud_revealer.clone();
        motion.connect_leave(move |_| rev.set_reveal_child(false));
    }
    overlay.add_controller(motion);

    // Smooth borderless drag-to-move via GTK4 `GestureDrag` -> `gdk4::Toplevel::begin_move`.
    let drag = gtk4::GestureDrag::new();
    drag.set_button(1);
    {
        let win_c = win.clone();
        let canvas_c = canvas.clone();
        drag.connect_drag_begin(move |gesture, sx, sy| {
            let Some(surface) = win_c.surface() else {
                return;
            };
            let Ok(toplevel) = surface.downcast::<gdk4::Toplevel>() else {
                return;
            };
            let pt = canvas_c
                .compute_point(&win_c, &gtk4::graphene::Point::new(sx as f32, sy as f32))
                .map_or((sx, sy), |p| (f64::from(p.x()), f64::from(p.y())));
            let (win_x, win_y) = pt;
            let timestamp = gesture.current_event_time();
            let device = gesture
                .current_event_device()
                .or_else(|| {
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
        let ocr_c = Rc::clone(&do_ocr);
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
        let win_c = win.clone();
        let view_c = Rc::clone(&view);
        let apply_c = Rc::clone(&apply_scale);
        let badge = Rc::clone(&show_badge);
        scroll.connect_scroll(move |ctrl, _dx, dy| {
            if dy.abs() < f64::EPSILON {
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
                win_c.set_opacity(next_opacity);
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
        let copy_c = Rc::clone(&do_copy);
        let save_c = Rc::clone(&do_save);
        let ocr_c = Rc::clone(&do_ocr);
        let qr_c = Rc::clone(&do_qr);
        let close_c = Rc::clone(&do_close);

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

#[derive(Debug, Default, Clone)]
struct PinSessionCounters {
    saved_path: Option<std::path::PathBuf>,
    copied_image: bool,
    ocr_text: Option<String>,
    ocr_language: Option<String>,
    copied_ocr_text: bool,
    qr_text: Option<String>,
    qr_kind: Option<String>,
    qr_summary: Option<String>,
    copied_qr_text: bool,
}

fn make_pin_btn(label: &str, tooltip: &str) -> gtk4::Button {
    let btn = gtk4::Button::with_label(label);
    btn.add_css_class("nyx-capture-pin-btn");
    btn.set_cursor_from_name(Some("pointer"));
    btn.set_tooltip_text(Some(tooltip));
    btn
}

fn pin_window_title(locale: UiLocale, source_name: Option<&str>) -> String {
    match (locale, source_name.filter(|s| !s.trim().is_empty())) {
        (UiLocale::ZhCn, Some(name)) => format!("Selandia 贴图 — {name}"),
        (UiLocale::ZhCn, None) => "Selandia 贴图".to_string(),
        (UiLocale::EnUs, Some(name)) => format!("Selandia Pin — {name}"),
        (UiLocale::EnUs, None) => "Selandia Pin".to_string(),
    }
}

/// Enumerate every user-facing Pin UI string for strict single-language copy validation.
pub fn collect_pin_ui_copy(locale: UiLocale) -> Vec<String> {
    vec![
        pin_window_title(locale, None),
        tr(locale, "已复制图片", "Image copied").to_string(),
        tr(locale, "剪贴板不可用", "Clipboard unavailable").to_string(),
        tr(locale, "无可用保存目录", "No save directory available").to_string(),
        tr(locale, "已保存图片", "Image saved").to_string(),
        tr(locale, "保存失败", "Save failed").to_string(),
        tr(locale, "识别中…", "Scanning...").to_string(),
        tr(locale, "扫码中…", "Scanning...").to_string(),
        tr(locale, "正在识别，请稍候…", "Scanning, please wait...").to_string(),
        tr(locale, "未识别到文字", "No text recognized").to_string(),
        tr(locale, "未检测到识字组件", "OCR tool not installed").to_string(),
        tr(locale, "文字识别失败", "OCR failed").to_string(),
        tr(locale, "重置缩放为原始大小", "Reset zoom to 1.0× (0)").to_string(),
        tr(locale, "复制", "Copy").to_string(),
        tr(locale, "复制图片 (Ctrl+C)", "Copy PNG (C)").to_string(),
        tr(locale, "保存", "Save").to_string(),
        tr(locale, "保存图片 (Ctrl+S)", "Save PNG (S)").to_string(),
        "OCR".to_string(),
        tr(locale, "离线文字识别 (Ctrl+O)", "Offline OCR (O)").to_string(),
        tr(locale, "扫码", "QR").to_string(),
        tr(locale, "扫描二维码并复制 (Ctrl+R)", "Scan QR & copy (R)").to_string(),
        tr(locale, "关闭贴图 (Esc)", "Close sticker (Q / Esc)").to_string(),
    ]
}

#[cfg(test)]
mod tests {
    use selandia_design::validate_single_language_copy;

    use super::*;

    #[test]
    fn opacity_and_scale_clamping_handle_bounds_and_non_finite() {
        assert_eq!(clamp_pin_opacity(0.0), PIN_OPACITY_MIN);
        assert_eq!(clamp_pin_opacity(-5.0), PIN_OPACITY_MIN);
        assert_eq!(clamp_pin_opacity(2.5), PIN_OPACITY_MAX);
        assert_eq!(clamp_pin_opacity(f64::NAN), PIN_OPACITY_MAX);
        assert_eq!(clamp_pin_opacity(f64::INFINITY), PIN_OPACITY_MAX);

        assert_eq!(clamp_pin_scale(0.01), PIN_SCALE_MIN);
        assert_eq!(clamp_pin_scale(10.0), PIN_SCALE_MAX);
        assert_eq!(clamp_pin_scale(f64::NAN), 1.0);
        assert_eq!(clamp_pin_scale(f64::NEG_INFINITY), 1.0);

        let mut st = PinViewState::default();
        for _ in 0..40 {
            st.step_opacity(-1.0);
        }
        assert_eq!(st.opacity, PIN_OPACITY_MIN);
        assert_eq!(st.opacity_label(), "25%");

        for _ in 0..40 {
            st.step_opacity(1.0);
        }
        assert_eq!(st.opacity, PIN_OPACITY_MAX);
        assert_eq!(st.opacity_label(), "100%");

        for _ in 0..50 {
            st.step_scale(1.0);
        }
        assert_eq!(st.scale, PIN_SCALE_MAX);
        assert_eq!(st.scale_label(), "4.0×");

        for _ in 0..50 {
            st.step_scale(-1.0);
        }
        assert_eq!(st.scale, PIN_SCALE_MIN);
        assert_eq!(st.scale_label(), "0.25×");

        st.reset_scale();
        assert_eq!(st.scale, 1.0);
        assert_eq!(st.scale_label(), "1.0×");
    }

    #[test]
    fn cli_numeric_parsers_and_window_dimensions_clamp_cleanly() {
        assert_eq!(parse_opacity_milli("0.1").unwrap(), 250);
        assert_eq!(parse_opacity_milli("80%").unwrap(), 800);
        assert_eq!(parse_opacity_milli("1.5").unwrap(), 1000);
        assert!(parse_opacity_milli("abc").is_err());
        assert!(parse_opacity_milli("NaN").is_err());

        assert_eq!(parse_scale_milli("0.1").unwrap(), 250);
        assert_eq!(parse_scale_milli("150%").unwrap(), 1500);
        assert_eq!(parse_scale_milli("9.0").unwrap(), 4000);
        assert!(parse_scale_milli("xyz").is_err());

        let st = PinViewState::new(0.8, 2.0);
        assert_eq!(st.window_dimensions(320, 200), (640, 400));
        let tiny = PinViewState::new(1.0, 0.25);
        assert_eq!(tiny.window_dimensions(80, 40), (PIN_MIN_WINDOW_PX, PIN_MIN_WINDOW_PX));
    }

    #[test]
    fn ensure_capture_prgname_sets_exact_niri_rule_id() {
        ensure_capture_prgname();
        assert_eq!(glib::prgname().as_deref(), Some(CAPTURE_PRGNAME));
        // Idempotent second call keeps the exact same prgname.
        ensure_capture_prgname();
        assert_eq!(glib::prgname().as_deref(), Some(CAPTURE_PRGNAME));
    }

    #[test]
    fn scan_in_flight_guard_blocks_overlap_and_releases_on_drop() {
        let guard = ScanInFlightGuard::new();
        assert!(!guard.is_busy());

        let permit = guard.try_acquire().expect("first acquire must succeed");
        assert!(guard.is_busy());
        assert!(guard.try_acquire().is_none());

        drop(permit);
        assert!(!guard.is_busy());

        // Subsequent acquire succeeds after RAII release.
        let permit2 = guard.try_acquire().expect("re-acquire after drop must succeed");
        assert!(guard.is_busy());
        drop(permit2);
        assert!(!guard.is_busy());
    }

    #[test]
    fn scan_in_flight_guard_allows_exactly_one_concurrent_thread() {
        let guard = ScanInFlightGuard::new();
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let wins = Arc::new(std::sync::atomic::AtomicUsize::new(0));

        let mut handles = Vec::new();
        for _ in 0..2 {
            let g = guard.clone();
            let b = Arc::clone(&barrier);
            let w = Arc::clone(&wins);
            handles.push(std::thread::spawn(move || {
                b.wait();
                if let Some(_permit) = g.try_acquire() {
                    w.fetch_add(1, Ordering::AcqRel);
                    std::thread::sleep(Duration::from_millis(30));
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(wins.load(Ordering::Acquire), 1);
        assert!(!guard.is_busy());
    }

    #[test]
    fn pin_ui_copy_passes_strict_single_language_validator() {
        for locale in UiLocale::ALL {
            for copy in collect_pin_ui_copy(locale) {
                assert_eq!(
                    validate_single_language_copy(locale, &copy),
                    Ok(()),
                    "Pin UI string {copy:?} violated strict {locale:?} policy"
                );
            }
        }
    }
}
