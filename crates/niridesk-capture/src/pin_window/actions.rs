//! Shared Pin-to-Screen user actions (copy PNG, save PNG, async off-thread OCR & QR scan)
//! and hover-HUD button helper.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::{UiLocale, tr};

use crate::error::CaptureError;
use crate::output::{
    copy_png_to_clipboard, default_screenshots_dir, run_ocr_on_png_bytes, unique_screenshot_path,
    write_bytes_atomic,
};
use crate::qr_scan::{format_qr_error_toast, format_qr_receipt, scan_png_bytes_for_qr};

use super::state::{MAX_PIN_BADGE_CHARS, PinSessionCounters, ScanInFlightGuard, sanitize_pin_text};

pub(super) struct BadgeHandlers {
    pub(super) show: Rc<dyn Fn(&str)>,
    pub(super) show_sticky: Rc<dyn Fn(&str)>,
    pub(super) cancel: Rc<dyn Fn()>,
}

fn cancel_badge_timer(timer: &RefCell<Option<glib::SourceId>>) {
    let prev = timer.borrow_mut().take();
    if let Some(src) = prev {
        src.remove();
    }
}

/// Build weak-ref-backed transient/sticky status badge handlers with leak-free `SourceId` cleanup.
pub(super) fn build_badge_handlers(badge_label: &gtk4::Label) -> BadgeHandlers {
    let seq = Rc::new(Cell::new(0_u64));
    let timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
    let show_sticky: Rc<dyn Fn(&str)> = {
        let lbl = badge_label.downgrade();
        let seq = Rc::clone(&seq);
        let timer = Rc::clone(&timer);
        Rc::new(move |msg: &str| {
            cancel_badge_timer(&timer);
            seq.set(seq.get().wrapping_add(1));
            if let Some(lbl) = lbl.upgrade() {
                lbl.set_text(&sanitize_pin_text(msg, MAX_PIN_BADGE_CHARS));
                lbl.set_visible(true);
            }
        })
    };
    let show: Rc<dyn Fn(&str)> = {
        let lbl = badge_label.downgrade();
        let seq = Rc::clone(&seq);
        let timer = Rc::clone(&timer);
        Rc::new(move |msg: &str| {
            cancel_badge_timer(&timer);
            let ticket = seq.get().wrapping_add(1);
            seq.set(ticket);
            if let Some(lbl) = lbl.upgrade() {
                lbl.set_text(&sanitize_pin_text(msg, MAX_PIN_BADGE_CHARS));
                lbl.set_visible(true);
            }
            let lbl_hide = lbl.clone();
            let seq_hide = Rc::clone(&seq);
            let timer_hide = Rc::clone(&timer);
            let src = glib::timeout_add_local_once(Duration::from_millis(1600), move || {
                *timer_hide.borrow_mut() = None;
                if seq_hide.get() == ticket
                    && let Some(lbl_hide) = lbl_hide.upgrade()
                {
                    lbl_hide.set_visible(false);
                }
            });
            let old = timer.borrow_mut().replace(src);
            if let Some(old) = old {
                old.remove();
            }
        })
    };
    let cancel: Rc<dyn Fn()> = Rc::new(move || {
        seq.set(seq.get().wrapping_add(1));
        cancel_badge_timer(&timer);
    });
    BadgeHandlers {
        show,
        show_sticky,
        cancel,
    }
}

pub(super) struct PinActions {
    pub(super) do_copy: Rc<dyn Fn()>,
    pub(super) do_save: Rc<dyn Fn()>,
    pub(super) do_ocr: Rc<dyn Fn()>,
    pub(super) do_qr: Rc<dyn Fn()>,
}

pub(super) fn build_pin_actions(
    locale: UiLocale,
    png_cache: &Rc<Vec<u8>>,
    badges: &BadgeHandlers,
    copy_text: bool,
    outcome: &Rc<RefCell<PinSessionCounters>>,
    scan_guard: ScanInFlightGuard,
    set_scan_buttons_sensitive: Rc<dyn Fn(bool)>,
) -> PinActions {
    let show_badge = &badges.show;
    let show_badge_sticky = &badges.show_sticky;
    let do_copy: Rc<dyn Fn()> = {
        let bytes = Rc::clone(png_cache);
        let badge = Rc::clone(show_badge);
        let counters = Rc::clone(outcome);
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

    let do_save: Rc<dyn Fn()> = {
        let bytes = Rc::clone(png_cache);
        let badge = Rc::clone(show_badge);
        let counters = Rc::clone(outcome);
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

    let do_ocr: Rc<dyn Fn()> = {
        let bytes = Rc::clone(png_cache);
        let badge = Rc::clone(show_badge);
        let badge_sticky = Rc::clone(show_badge_sticky);
        let counters = Rc::clone(outcome);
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
                let res =
                    gio::spawn_blocking(move || run_ocr_on_png_bytes(&png_owned, None, copy_text))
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
                        } else if !copy_text {
                            tr(
                                locale,
                                "已识别文字，未自动复制",
                                "Text recognized. Automatic copying is off.",
                            )
                            .into()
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

    let do_qr: Rc<dyn Fn()> = {
        let bytes = Rc::clone(png_cache);
        let badge = Rc::clone(show_badge);
        let badge_sticky = Rc::clone(show_badge_sticky);
        let counters = Rc::clone(outcome);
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
                let res =
                    gio::spawn_blocking(move || scan_png_bytes_for_qr(&png_owned, copy_text)).await;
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
                        badge_done(&format_qr_receipt(locale, &qr, copy_text));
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

    PinActions {
        do_copy,
        do_save,
        do_ocr,
        do_qr,
    }
}

pub(super) fn make_pin_btn(label: &str, tooltip: &str) -> gtk4::Button {
    let btn = gtk4::Button::with_label(label);
    btn.add_css_class("nd-capture-pin-btn");
    btn.set_cursor_from_name(Some("pointer"));
    btn.set_tooltip_text(Some(tooltip));
    btn
}
