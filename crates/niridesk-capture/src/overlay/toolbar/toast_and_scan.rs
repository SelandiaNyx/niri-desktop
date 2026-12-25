//! Destroy-guarded weak toast notification pill, OCR/QR scan concurrency guard,
//! and pure inline annotation text/size sanitizers for the capture overlay toolbar.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;

pub(super) const MAX_INLINE_TEXT_CHARS: usize = 512;

pub(super) struct ToastAndScanHandles {
    pub destroyed: Rc<Cell<bool>>,
    pub show_toast: Rc<dyn Fn(&str)>,
    pub show_toast_sticky: Rc<dyn Fn(&str)>,
    pub scan_guard: crate::pin_window::ScanInFlightGuard,
    pub scan_buttons: Rc<RefCell<Vec<glib::WeakRef<gtk4::Button>>>>,
    pub set_scan_buttons_sensitive: Rc<dyn Fn(bool)>,
}

/// Returns `true` for invisible Unicode format/Bidi scalars that can spoof terminal or UI text.
const fn is_bidi_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Strip control and invisible Unicode format/Bidi chars, collapse whitespace runs, trim, and cap
/// length.
pub(super) fn sanitize_inline_annotation_text(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_ws = true;
    let mut count = 0_usize;
    for ch in raw.chars() {
        if ch.is_control() || is_bidi_format_char(ch) {
            continue;
        }
        if ch.is_whitespace() {
            if !prev_ws && count < MAX_INLINE_TEXT_CHARS {
                out.push(' ');
                count += 1;
                prev_ws = true;
            }
            continue;
        }
        if count >= MAX_INLINE_TEXT_CHARS {
            break;
        }
        out.push(ch);
        count += 1;
        prev_ws = false;
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Guard against non-finite stroke widths before clamping inline text annotation size.
pub(super) fn compute_annotation_font_size(stroke_width: f64) -> f64 {
    let w = if stroke_width.is_finite() {
        stroke_width
    } else {
        4.0
    };
    (w * 3.5 + 10.0).clamp(14.0, 36.0)
}

pub(super) fn build_toast_and_scan(
    win: &gtk4::Window,
    root_overlay: &gtk4::Overlay,
) -> ToastAndScanHandles {
    // Toast notification pill (top-center).
    let toast_label = gtk4::Label::new(None);
    toast_label.add_css_class("nd-capture-toast");
    toast_label.set_halign(gtk4::Align::Center);
    toast_label.set_valign(gtk4::Align::Start);
    toast_label.set_margin_top(20);
    toast_label.set_visible(false);
    root_overlay.add_overlay(&toast_label);

    let destroyed = Rc::new(Cell::new(false));
    let toast_gen = Rc::new(Cell::new(0_u64));
    let toast_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));

    let show_toast_sticky = {
        let toast_w = toast_label.downgrade();
        let seq = Rc::clone(&toast_gen);
        let timer = Rc::clone(&toast_timer);
        let gone = Rc::clone(&destroyed);
        Rc::new(move |msg: &str| {
            if gone.get() {
                return;
            }
            let Some(toast) = toast_w.upgrade() else {
                return;
            };
            if let Some(src) = timer.borrow_mut().take() {
                src.remove();
            }
            // Bump generation so prior auto-hide timers cannot dismiss an active "Scanning..." pill.
            let ticket = seq.get().wrapping_add(1);
            seq.set(ticket);
            toast.set_text(msg);
            toast.set_visible(true);
        })
    };

    let show_toast = {
        let toast_w = toast_label.downgrade();
        let seq = Rc::clone(&toast_gen);
        let timer = Rc::clone(&toast_timer);
        let gone = Rc::clone(&destroyed);
        Rc::new(move |msg: &str| {
            if gone.get() {
                return;
            }
            let Some(toast) = toast_w.upgrade() else {
                return;
            };
            if let Some(src) = timer.borrow_mut().take() {
                src.remove();
            }
            let ticket = seq.get().wrapping_add(1);
            seq.set(ticket);
            toast.set_text(msg);
            toast.set_visible(true);
            let toast_hide_w = toast_w.clone();
            let seq_hide = Rc::clone(&seq);
            let timer_hide = Rc::clone(&timer);
            let gone_hide = Rc::clone(&gone);
            let src = glib::timeout_add_local_once(Duration::from_millis(2400), move || {
                *timer_hide.borrow_mut() = None;
                if !gone_hide.get()
                    && seq_hide.get() == ticket
                    && let Some(toast_hide) = toast_hide_w.upgrade()
                {
                    toast_hide.set_visible(false);
                }
            });
            *timer.borrow_mut() = Some(src);
        })
    };

    {
        let timer_destroy = Rc::clone(&toast_timer);
        let seq_destroy = Rc::clone(&toast_gen);
        let gone_destroy = Rc::clone(&destroyed);
        win.connect_destroy(move |_| {
            gone_destroy.set(true);
            seq_destroy.set(seq_destroy.get().wrapping_add(1));
            if let Some(src) = timer_destroy.borrow_mut().take() {
                src.remove();
            }
        });
    }

    let scan_guard = crate::pin_window::ScanInFlightGuard::new();
    let scan_buttons: Rc<RefCell<Vec<glib::WeakRef<gtk4::Button>>>> =
        Rc::new(RefCell::new(Vec::new()));
    let set_scan_buttons_sensitive = {
        let btns = Rc::clone(&scan_buttons);
        let gone = Rc::clone(&destroyed);
        Rc::new(move |sensitive: bool| {
            if gone.get() {
                return;
            }
            for b_w in btns.borrow().iter() {
                if let Some(b) = b_w.upgrade() {
                    b.set_sensitive(sensitive);
                }
            }
        })
    };

    ToastAndScanHandles {
        destroyed,
        show_toast,
        show_toast_sticky,
        scan_guard,
        scan_buttons,
        set_scan_buttons_sensitive,
    }
}
