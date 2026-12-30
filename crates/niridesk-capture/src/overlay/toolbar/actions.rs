//! Single-shot finish closures (Pin, Copy, Save, Cancel), async OCR/QR handlers,
//! and action button builders (with weak window & button references to prevent cycles).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::{UiLocale, tr};

use crate::cli::{CaptureResult, DimensionsJson, GeometryJson};
use crate::error::CaptureError;
use crate::output::{
    copy_png_to_clipboard, default_screenshots_dir, resolve_save_path, run_ocr_on_png_bytes,
    unique_screenshot_path, write_bytes_atomic,
};
use crate::qr_scan::{format_qr_error_toast, format_qr_receipt, scan_png_bytes_for_qr};

use super::toast_and_scan::ToastAndScanHandles;
use crate::overlay::copy::{
    format_ocr_error_toast, format_ocr_render_error_toast, format_ocr_result_toast,
};
use crate::overlay::state::CaptureSessionState;

pub(super) struct ActionToolbarHandles {
    pub do_ocr: Rc<dyn Fn()>,
    pub do_qr: Rc<dyn Fn()>,
    pub finish_pin: Rc<dyn Fn()>,
    pub finish_copy: Rc<dyn Fn()>,
    pub finish_save: Rc<dyn Fn()>,
    pub finish_cancel: Rc<dyn Fn()>,
}

pub(super) fn build_action_controls(
    win: &gtk4::Window,
    toolbar: &gtk4::Box,
    state: &Rc<RefCell<CaptureSessionState>>,
    main_loop: &glib::MainLoop,
    toast_scan: &ToastAndScanHandles,
    locale: UiLocale,
    is_zh: bool,
) -> ActionToolbarHandles {
    let copy_text = state.borrow().copy_text_after_scan;
    let win_w = win.downgrade();
    let finished = Rc::new(Cell::new(false));

    let do_qr = {
        let st_c = Rc::clone(state);
        let toast_c = Rc::clone(&toast_scan.show_toast);
        let toast_sticky_c = Rc::clone(&toast_scan.show_toast_sticky);
        let guard = toast_scan.scan_guard.clone();
        let set_btns = Rc::clone(&toast_scan.set_scan_buttons_sensitive);
        let gone = Rc::clone(&toast_scan.destroyed);
        Rc::new(move || {
            let Some(permit) = guard.try_acquire() else {
                toast_c(tr(locale, "正在识别，请稍候…", "Scanning, please wait..."));
                return;
            };
            let png_bytes = {
                let st = st_c.borrow();
                match st.render_final_png() {
                    Ok((b, _, _)) => b,
                    Err(_) => {
                        drop(permit);
                        toast_c(format_ocr_render_error_toast(locale));
                        return;
                    }
                }
            };
            set_btns(false);
            toast_sticky_c(tr(locale, "扫码中…", "Scanning..."));
            let toast_done = Rc::clone(&toast_c);
            let set_btns_done = Rc::clone(&set_btns);
            let gone_done = Rc::clone(&gone);
            glib::MainContext::default().spawn_local(async move {
                let res =
                    gio::spawn_blocking(move || scan_png_bytes_for_qr(&png_bytes, copy_text)).await;
                drop(permit);
                if gone_done.get() {
                    return;
                }
                set_btns_done(true);
                match res {
                    Ok(Ok(qr)) => toast_done(&format_qr_receipt(locale, &qr, copy_text)),
                    Ok(Err(err)) => toast_done(&format_qr_error_toast(locale, &err)),
                    Err(_) => toast_done(&format_qr_error_toast(
                        locale,
                        &CaptureError::CommandFailed("worker aborted".into()),
                    )),
                }
            });
        })
    };

    let finish_pin = {
        let st_c = Rc::clone(state);
        let win_w = win_w.clone();
        let loop_c = main_loop.clone();
        let fin = Rc::clone(&finished);
        Rc::new(move || {
            if fin.replace(true) {
                return;
            }
            let res = {
                let mut st = st_c.borrow_mut();
                st.render_final_surface().map(|surf| {
                    let pw = surf.width().max(0) as u32;
                    let ph = surf.height().max(0) as u32;
                    let src_name = st.source_name.clone();
                    st.launch_pin_after_close = Some((surf, src_name));
                    CaptureResult {
                        mode: st.mode_name.clone(),
                        geometry: st.selection_global.map(|g| GeometryJson {
                            x: g.x,
                            y: g.y,
                            width: g.width,
                            height: g.height,
                        }),
                        physical_size: Some(DimensionsJson {
                            width: pw,
                            height: ph,
                        }),
                        saved_path: None,
                        copied_image: false,
                        ocr_text: None,
                        ocr_language: None,
                        copied_ocr_text: false,
                        qr_text: None,
                        qr_kind: None,
                        qr_summary: None,
                        copied_qr_text: false,
                        pinned: true,
                        annotations_count: st.doc.len(),
                        cancelled: false,
                    }
                })
            };
            st_c.borrow_mut().outcome = Some(res);
            if let Some(w) = win_w.upgrade() {
                w.close();
            }
            loop_c.quit();
        })
    };

    let do_ocr = {
        let st_c = Rc::clone(state);
        let toast_c = Rc::clone(&toast_scan.show_toast);
        let toast_sticky_c = Rc::clone(&toast_scan.show_toast_sticky);
        let guard = toast_scan.scan_guard.clone();
        let set_btns = Rc::clone(&toast_scan.set_scan_buttons_sensitive);
        let gone = Rc::clone(&toast_scan.destroyed);
        Rc::new(move || {
            let Some(permit) = guard.try_acquire() else {
                toast_c(tr(locale, "正在识别，请稍候…", "Scanning, please wait..."));
                return;
            };
            let (png_bytes, lang_pref) = {
                let st = st_c.borrow();
                match st.render_final_png() {
                    Ok((b, _, _)) => (b, st.ocr_lang.clone()),
                    Err(_e) => {
                        drop(permit);
                        toast_c(format_ocr_render_error_toast(locale));
                        return;
                    }
                }
            };
            set_btns(false);
            toast_sticky_c(tr(locale, "识别中…", "Scanning..."));
            let toast_done = Rc::clone(&toast_c);
            let set_btns_done = Rc::clone(&set_btns);
            let gone_done = Rc::clone(&gone);
            glib::MainContext::default().spawn_local(async move {
                let res = gio::spawn_blocking(move || {
                    run_ocr_on_png_bytes(&png_bytes, lang_pref.as_deref(), copy_text)
                })
                .await;
                drop(permit);
                if gone_done.get() {
                    return;
                }
                set_btns_done(true);
                match res {
                    Ok(Ok(ocr)) => {
                        let count = ocr.text.chars().count();
                        let msg = if count > 0 && !copy_text {
                            tr(
                                locale,
                                "已识别文字，未自动复制",
                                "Text recognized. Automatic copying is off.",
                            )
                            .into()
                        } else {
                            format_ocr_result_toast(
                                locale,
                                count,
                                &ocr.language_used,
                                ocr.copied_to_clipboard,
                            )
                        };
                        toast_done(&msg);
                    }
                    Ok(Err(err)) => {
                        toast_done(&format_ocr_error_toast(locale, &err));
                    }
                    Err(_) => {
                        toast_done(&format_ocr_error_toast(
                            locale,
                            &CaptureError::CommandFailed("worker aborted".into()),
                        ));
                    }
                }
            });
        })
    };

    let finish_copy = {
        let st_c = Rc::clone(state);
        let win_w = win_w.clone();
        let loop_c = main_loop.clone();
        let fin = Rc::clone(&finished);
        Rc::new(move || {
            if fin.replace(true) {
                return;
            }
            let res = {
                let st = st_c.borrow();
                st.render_final_png().and_then(|(png_bytes, pw, ph)| {
                    copy_png_to_clipboard(&png_bytes)?;
                    Ok(CaptureResult {
                        mode: st.mode_name.clone(),
                        geometry: st.selection_global.map(|g| GeometryJson {
                            x: g.x,
                            y: g.y,
                            width: g.width,
                            height: g.height,
                        }),
                        physical_size: Some(DimensionsJson {
                            width: pw,
                            height: ph,
                        }),
                        saved_path: None,
                        copied_image: true,
                        ocr_text: None,
                        ocr_language: None,
                        copied_ocr_text: false,
                        qr_text: None,
                        qr_kind: None,
                        qr_summary: None,
                        copied_qr_text: false,
                        pinned: false,
                        annotations_count: st.doc.len(),
                        cancelled: false,
                    })
                })
            };
            st_c.borrow_mut().outcome = Some(res);
            if let Some(w) = win_w.upgrade() {
                w.close();
            }
            loop_c.quit();
        })
    };

    let finish_save = {
        let st_c = Rc::clone(state);
        let win_w = win_w.clone();
        let loop_c = main_loop.clone();
        let fin = Rc::clone(&finished);
        Rc::new(move || {
            if fin.replace(true) {
                return;
            }
            let res = {
                let st = st_c.borrow();
                st.render_final_png().and_then(|(png_bytes, pw, ph)| {
                    let target_path = resolve_save_path(&st.save_target)
                        .unwrap_or_else(|| unique_screenshot_path(&default_screenshots_dir()));
                    let saved_path = write_bytes_atomic(&target_path, &png_bytes)?;
                    let copied_image = if st.copy_on_finish {
                        copy_png_to_clipboard(&png_bytes).is_ok()
                    } else {
                        false
                    };
                    Ok(CaptureResult {
                        mode: st.mode_name.clone(),
                        geometry: st.selection_global.map(|g| GeometryJson {
                            x: g.x,
                            y: g.y,
                            width: g.width,
                            height: g.height,
                        }),
                        physical_size: Some(DimensionsJson {
                            width: pw,
                            height: ph,
                        }),
                        saved_path: Some(saved_path),
                        copied_image,
                        ocr_text: None,
                        ocr_language: None,
                        copied_ocr_text: false,
                        qr_text: None,
                        qr_kind: None,
                        qr_summary: None,
                        copied_qr_text: false,
                        pinned: false,
                        annotations_count: st.doc.len(),
                        cancelled: false,
                    })
                })
            };
            st_c.borrow_mut().outcome = Some(res);
            if let Some(w) = win_w.upgrade() {
                w.close();
            }
            loop_c.quit();
        })
    };

    let finish_cancel = {
        let st_c = Rc::clone(state);
        let win_w = win_w;
        let loop_c = main_loop.clone();
        let fin = finished;
        Rc::new(move || {
            if fin.replace(true) {
                return;
            }
            st_c.borrow_mut().outcome = Some(Err(CaptureError::Cancelled));
            if let Some(w) = win_w.upgrade() {
                w.close();
            }
            loop_c.quit();
        })
    };

    // Action buttons: OCR, QR, Pin, Copy, Save, Cancel.
    let ocr_btn = gtk4::Button::with_label("OCR");
    ocr_btn.add_css_class("nd-capture-action");
    ocr_btn.set_cursor_from_name(Some("pointer"));
    ocr_btn.set_tooltip_text(Some(if is_zh {
        "离线文字识别并复制到剪贴板 (Ctrl+O)"
    } else {
        "Offline OCR to clipboard (Ctrl+O)"
    }));
    {
        let do_ocr_c = Rc::clone(&do_ocr);
        ocr_btn.connect_clicked(move |_| do_ocr_c());
    }
    toolbar.append(&ocr_btn);

    let qr_btn = gtk4::Button::with_label(tr(locale, "扫码", "QR"));
    qr_btn.add_css_class("nd-capture-action");
    qr_btn.set_cursor_from_name(Some("pointer"));
    qr_btn.set_tooltip_text(Some(tr(
        locale,
        "离线扫描二维码或条码并复制 (Ctrl+Q)",
        "Offline QR/barcode scan & copy (Ctrl+Q)",
    )));
    {
        let do_qr_c = Rc::clone(&do_qr);
        qr_btn.connect_clicked(move |_| do_qr_c());
    }
    toast_scan.scan_buttons.borrow_mut().push(ocr_btn.downgrade());
    toast_scan.scan_buttons.borrow_mut().push(qr_btn.downgrade());
    toolbar.append(&qr_btn);

    let pin_btn = gtk4::Button::with_label(tr(locale, "贴图", "Pin"));
    pin_btn.add_css_class("nd-capture-action");
    pin_btn.set_cursor_from_name(Some("pointer"));
    pin_btn.set_tooltip_text(Some(tr(
        locale,
        "将选区固定为桌面悬浮贴图 (Ctrl+P)",
        "Pin selection as floating sticker (Ctrl+P)",
    )));
    {
        let pin_c = Rc::clone(&finish_pin);
        pin_btn.connect_clicked(move |_| pin_c());
    }
    toolbar.append(&pin_btn);

    let copy_btn = gtk4::Button::with_label(if is_zh { "复制" } else { "Copy" });
    copy_btn.add_css_class("nd-capture-action");
    copy_btn.add_css_class("primary");
    copy_btn.set_cursor_from_name(Some("pointer"));
    copy_btn.set_tooltip_text(Some(if is_zh {
        "复制 PNG 到剪贴板 (Ctrl+C / Enter)"
    } else {
        "Copy PNG to clipboard (Ctrl+C / Enter)"
    }));
    {
        let copy_c = Rc::clone(&finish_copy);
        copy_btn.connect_clicked(move |_| copy_c());
    }
    toolbar.append(&copy_btn);

    let save_btn = gtk4::Button::with_label(if is_zh { "保存" } else { "Save" });
    save_btn.add_css_class("nd-capture-action");
    save_btn.add_css_class("success");
    save_btn.set_cursor_from_name(Some("pointer"));
    save_btn.set_tooltip_text(Some(if is_zh {
        "原子保存 PNG (Ctrl+S)"
    } else {
        "Save PNG atomically (Ctrl+S)"
    }));
    {
        let save_c = Rc::clone(&finish_save);
        save_btn.connect_clicked(move |_| save_c());
    }
    toolbar.append(&save_btn);

    let cancel_btn = gtk4::Button::with_label("✕");
    cancel_btn.add_css_class("nd-capture-action");
    cancel_btn.add_css_class("danger");
    cancel_btn.set_cursor_from_name(Some("pointer"));
    cancel_btn.set_tooltip_text(Some(if is_zh { "取消 (Esc)" } else { "Cancel (Esc)" }));
    {
        let cancel_c = Rc::clone(&finish_cancel);
        cancel_btn.connect_clicked(move |_| cancel_c());
    }
    toolbar.append(&cancel_btn);

    ActionToolbarHandles {
        do_ocr,
        do_qr,
        finish_pin,
        finish_copy,
        finish_save,
        finish_cancel,
    }
}
