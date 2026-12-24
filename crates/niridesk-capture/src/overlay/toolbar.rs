//! Floating vector annotation toolbar, toast notification pill, inline text entry,
//! and action closures (async OCR/QR, Pin, Copy, Save, Cancel) for the capture overlay.
//!
//! Does NOT own pointer/keyboard event routing (`pointer_kbd.rs`) or Cairo painting (`canvas_render.rs`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::{UiLocale, tr};

use crate::annotations::{
    ANNOTATION_SWATCHES, AnnotationShape, Rgba, STROKE_WIDTH_PRESETS, ToolKind,
    localized_swatch_label,
};
use crate::cli::{CaptureResult, DimensionsJson, GeometryJson};
use crate::error::CaptureError;
use crate::output::{
    copy_png_to_clipboard, default_screenshots_dir, resolve_save_path, run_ocr_on_png_bytes,
    unique_screenshot_path, write_bytes_atomic,
};
use crate::qr_scan::{format_qr_error_toast, format_qr_result_toast, scan_png_bytes_for_qr};
use crate::theme::CaptureTheme;

use super::copy::{
    format_ocr_error_toast, format_ocr_render_error_toast, format_ocr_result_toast,
    tool_button_tooltip,
};
use super::state::{CaptureSessionState, OverlayPhase};

pub(super) struct OverlayToolbarHandles {
    pub root_overlay: gtk4::Overlay,
    pub canvas: gtk4::DrawingArea,
    pub text_box: gtk4::Box,
    pub text_entry: gtk4::Entry,
    pub toolbar: gtk4::Box,
    pub tool_buttons: Rc<RefCell<Vec<(ToolKind, gtk4::Button)>>>,
    pub show_toast: Rc<dyn Fn(&str)>,
    pub do_ocr: Rc<dyn Fn()>,
    pub do_qr: Rc<dyn Fn()>,
    pub finish_pin: Rc<dyn Fn()>,
    pub finish_copy: Rc<dyn Fn()>,
    pub finish_save: Rc<dyn Fn()>,
    pub finish_cancel: Rc<dyn Fn()>,
}

pub(super) fn build_overlay_toolbar(
    win: &gtk4::Window,
    state: &Rc<RefCell<CaptureSessionState>>,
    capture_theme: &CaptureTheme,
    main_loop: &glib::MainLoop,
) -> OverlayToolbarHandles {
    let locale: UiLocale = capture_theme.locale;
    let is_zh = capture_theme.is_zh();
    let root_overlay = gtk4::Overlay::new();
    let canvas = gtk4::DrawingArea::new();
    canvas.set_hexpand(true);
    canvas.set_vexpand(true);
    canvas.set_can_focus(true);
    if state.borrow().phase == OverlayPhase::Selecting {
        canvas.set_cursor_from_name(Some("crosshair"));
    }
    root_overlay.set_child(Some(&canvas));

    let win = win.clone();
    let state = Rc::clone(state);
    let main_loop = main_loop.clone();

    // Toast notification pill (top-center).
    let toast_label = gtk4::Label::new(None);
    toast_label.add_css_class("nd-capture-toast");
    toast_label.set_halign(gtk4::Align::Center);
    toast_label.set_valign(gtk4::Align::Start);
    toast_label.set_margin_top(20);
    toast_label.set_visible(false);
    root_overlay.add_overlay(&toast_label);

    let toast_gen = Rc::new(Cell::new(0_u64));
    let toast_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
    let show_toast_sticky = {
        let toast = toast_label.clone();
        let seq = Rc::clone(&toast_gen);
        let timer = Rc::clone(&toast_timer);
        Rc::new(move |msg: &str| {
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
        let toast = toast_label.clone();
        let seq = Rc::clone(&toast_gen);
        let timer = Rc::clone(&toast_timer);
        Rc::new(move |msg: &str| {
            if let Some(src) = timer.borrow_mut().take() {
                src.remove();
            }
            let ticket = seq.get().wrapping_add(1);
            seq.set(ticket);
            toast.set_text(msg);
            toast.set_visible(true);
            let toast_hide = toast.clone();
            let seq_hide = Rc::clone(&seq);
            let timer_hide = Rc::clone(&timer);
            let src = glib::timeout_add_local_once(Duration::from_millis(2400), move || {
                *timer_hide.borrow_mut() = None;
                if seq_hide.get() == ticket {
                    toast_hide.set_visible(false);
                }
            });
            *timer.borrow_mut() = Some(src);
        })
    };
    {
        let timer_destroy = Rc::clone(&toast_timer);
        win.connect_destroy(move |_| {
            if let Some(src) = timer_destroy.borrow_mut().take() {
                src.remove();
            }
        });
    }
    let scan_guard = crate::pin_window::ScanInFlightGuard::new();
    let scan_buttons: Rc<RefCell<Vec<gtk4::Button>>> = Rc::new(RefCell::new(Vec::new()));
    let set_scan_buttons_sensitive = {
        let btns = Rc::clone(&scan_buttons);
        Rc::new(move |sensitive: bool| {
            for b in btns.borrow().iter() {
                b.set_sensitive(sensitive);
            }
        })
    };

    // Inline text annotation entry popover.
    let text_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    text_box.add_css_class("nd-capture-text-box");
    text_box.set_halign(gtk4::Align::Start);
    text_box.set_valign(gtk4::Align::Start);
    text_box.set_visible(false);

    let text_entry = gtk4::Entry::new();
    text_entry.add_css_class("nd-capture-text-entry");
    text_entry.set_placeholder_text(Some(if is_zh {
        "输入标注文字，Enter 确认"
    } else {
        "Type annotation, press Enter"
    }));
    text_box.append(&text_entry);
    root_overlay.add_overlay(&text_box);

    // Floating vector annotation toolbar (bottom-center, visible in Annotating phase).
    let toolbar = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    toolbar.add_css_class("nd-capture-toolbar");
    toolbar.set_halign(gtk4::Align::Center);
    toolbar.set_valign(gtk4::Align::End);
    toolbar.set_margin_bottom(22);
    toolbar.set_visible(state.borrow().phase == OverlayPhase::Annotating);
    root_overlay.add_overlay(&toolbar);

    // Populate tool buttons.
    let tool_buttons: Rc<RefCell<Vec<(ToolKind, gtk4::Button)>>> = Rc::new(RefCell::new(Vec::new()));
    for tool in ToolKind::ALL {
        let btn = gtk4::Button::with_label(tool.icon_glyph());
        btn.add_css_class("nd-capture-tool");
        btn.set_cursor_from_name(Some("pointer"));
        btn.set_tooltip_text(Some(&tool_button_tooltip(tool, locale)));
        if state.borrow().tool == tool {
            btn.add_css_class("active");
        }
        let st_c = Rc::clone(&state);
        let btns_c = Rc::clone(&tool_buttons);
        let canvas_c = canvas.clone();
        btn.connect_clicked(move |_| {
            st_c.borrow_mut().tool = tool;
            for (k, b) in btns_c.borrow().iter() {
                if *k == tool {
                    b.add_css_class("active");
                } else {
                    b.remove_css_class("active");
                }
            }
            canvas_c.queue_draw();
        });
        toolbar.append(&btn);
        tool_buttons.borrow_mut().push((tool, btn));
    }

    append_toolbar_sep(&toolbar);

    // Populate color swatch buttons (active theme accent + curated localized palette).
    let swatch_buttons: Rc<RefCell<Vec<(Rgba, gtk4::Button)>>> = Rc::new(RefCell::new(Vec::new()));
    let mut palette: Vec<(String, Rgba)> = vec![(
        if is_zh { "主题强调色" } else { "Theme Accent" }.to_string(),
        Rgba::from_design_rgb(capture_theme.theme.roles.accent),
    )];
    for (idx, (en_name, c)) in ANNOTATION_SWATCHES.iter().copied().enumerate() {
        if !palette.iter().any(|(_, existing)| *existing == c) {
            palette.push((localized_swatch_label(idx, en_name, is_zh), c));
        }
    }

    for (idx, (name, swatch_rgba)) in palette.into_iter().take(7).enumerate() {
        let btn = gtk4::Button::new();
        btn.add_css_class("nd-capture-swatch");
        btn.set_cursor_from_name(Some("pointer"));
        btn.set_tooltip_text(Some(&name));
        let swatch_css = gtk4::CssProvider::new();
        swatch_css.load_from_string(&format!(
            "button.nd-capture-swatch {{ background-color: {}; }}",
            swatch_rgba.to_hex()
        ));
        #[allow(deprecated)]
        btn.style_context()
            .add_provider(&swatch_css, gtk4::STYLE_PROVIDER_PRIORITY_USER);
        if idx == 0 {
            btn.add_css_class("active");
        }
        let st_c = Rc::clone(&state);
        let sw_c = Rc::clone(&swatch_buttons);
        btn.connect_clicked(move |_| {
            st_c.borrow_mut().color = swatch_rgba;
            for (c, b) in sw_c.borrow().iter() {
                if *c == swatch_rgba {
                    b.add_css_class("active");
                } else {
                    b.remove_css_class("active");
                }
            }
        });
        toolbar.append(&btn);
        swatch_buttons.borrow_mut().push((swatch_rgba, btn));
    }

    append_toolbar_sep(&toolbar);

    // Stroke thickness cycle button (S / M / L / XL).
    let stroke_btn = gtk4::Button::with_label("4px");
    stroke_btn.add_css_class("nd-capture-tool");
    stroke_btn.set_cursor_from_name(Some("pointer"));
    stroke_btn.set_tooltip_text(Some(if is_zh {
        "切换线条粗细"
    } else {
        "Cycle stroke width"
    }));
    {
        let st_c = Rc::clone(&state);
        let sb_c = stroke_btn.clone();
        stroke_btn.connect_clicked(move |_| {
            let mut st = st_c.borrow_mut();
            let next_idx = STROKE_WIDTH_PRESETS
                .iter()
                .position(|&w| (w - st.stroke_width).abs() < 0.5)
                .map_or(1, |i| (i + 1) % STROKE_WIDTH_PRESETS.len());
            st.stroke_width = STROKE_WIDTH_PRESETS[next_idx];
            sb_c.set_label(&format!("{}px", st.stroke_width as u32));
        });
    }
    toolbar.append(&stroke_btn);

    append_toolbar_sep(&toolbar);

    // Undo / Redo buttons.
    let undo_btn = gtk4::Button::with_label("↶");
    undo_btn.add_css_class("nd-capture-tool");
    undo_btn.set_cursor_from_name(Some("pointer"));
    undo_btn.set_tooltip_text(Some(if is_zh { "撤销 (Ctrl+Z)" } else { "Undo (Ctrl+Z)" }));
    {
        let st_c = Rc::clone(&state);
        let canvas_c = canvas.clone();
        undo_btn.connect_clicked(move |_| {
            let mut st = st_c.borrow_mut();
            if st.doc.undo() {
                st.rebuild_redacted_cache();
                canvas_c.queue_draw();
            }
        });
    }
    toolbar.append(&undo_btn);

    let redo_btn = gtk4::Button::with_label("↷");
    redo_btn.add_css_class("nd-capture-tool");
    redo_btn.set_cursor_from_name(Some("pointer"));
    redo_btn.set_tooltip_text(Some(if is_zh { "重做 (Ctrl+Y)" } else { "Redo (Ctrl+Y)" }));
    {
        let st_c = Rc::clone(&state);
        let canvas_c = canvas.clone();
        redo_btn.connect_clicked(move |_| {
            let mut st = st_c.borrow_mut();
            if st.doc.redo() {
                st.rebuild_redacted_cache();
                canvas_c.queue_draw();
            }
        });
    }
    toolbar.append(&redo_btn);

    append_toolbar_sep(&toolbar);

    // Shared finish closures for 1-click async OCR, async QR, Pin, Copy, Save, Cancel.
    let do_qr = {
        let st_c = Rc::clone(&state);
        let toast_c = Rc::clone(&show_toast);
        let toast_sticky_c = Rc::clone(&show_toast_sticky);
        let guard = scan_guard.clone();
        let set_btns = Rc::clone(&set_scan_buttons_sensitive);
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
            glib::MainContext::default().spawn_local(async move {
                let res = gio::spawn_blocking(move || scan_png_bytes_for_qr(&png_bytes, true)).await;
                drop(permit);
                set_btns_done(true);
                match res {
                    Ok(Ok(qr)) => toast_done(&format_qr_result_toast(locale, &qr)),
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
        let st_c = Rc::clone(&state);
        let win_c = win.clone();
        let loop_c = main_loop.clone();
        Rc::new(move || {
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
            win_c.close();
            loop_c.quit();
        })
    };

    let do_ocr = {
        let st_c = Rc::clone(&state);
        let toast_c = Rc::clone(&show_toast);
        let toast_sticky_c = Rc::clone(&show_toast_sticky);
        let guard = scan_guard;
        let set_btns = set_scan_buttons_sensitive;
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
            glib::MainContext::default().spawn_local(async move {
                let res = gio::spawn_blocking(move || {
                    run_ocr_on_png_bytes(&png_bytes, lang_pref.as_deref(), true)
                })
                .await;
                drop(permit);
                set_btns_done(true);
                match res {
                    Ok(Ok(ocr)) => {
                        let count = ocr.text.chars().count();
                        let msg = format_ocr_result_toast(
                            locale,
                            count,
                            &ocr.language_used,
                            ocr.copied_to_clipboard,
                        );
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
        let st_c = Rc::clone(&state);
        let win_c = win.clone();
        let loop_c = main_loop.clone();
        Rc::new(move || {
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
            win_c.close();
            loop_c.quit();
        })
    };

    let finish_save = {
        let st_c = Rc::clone(&state);
        let win_c = win.clone();
        let loop_c = main_loop.clone();
        Rc::new(move || {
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
            win_c.close();
            loop_c.quit();
        })
    };

    let finish_cancel = {
        let st_c = Rc::clone(&state);
        let win_c = win.clone();
        let loop_c = main_loop.clone();
        Rc::new(move || {
            st_c.borrow_mut().outcome = Some(Err(CaptureError::Cancelled));
            win_c.close();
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
    scan_buttons.borrow_mut().push(ocr_btn.clone());
    scan_buttons.borrow_mut().push(qr_btn.clone());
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

    // Inline text entry activation commits a Text annotation.
    {
        let st_c = Rc::clone(&state);
        let tb_c = text_box.clone();
        let entry_c = text_entry.clone();
        let canvas_c = canvas.clone();
        text_entry.connect_activate(move |_| {
            let txt = entry_c.text().trim().to_string();
            let mut st = st_c.borrow_mut();
            if let Some(anchor) = st.pending_text_anchor.take()
                && !txt.is_empty()
            {
                let color = st.color;
                let font_size = (st.stroke_width * 3.5 + 10.0).clamp(14.0, 36.0);
                st.doc.push(AnnotationShape::Text {
                    anchor,
                    text: txt,
                    font_size,
                    color,
                    background_pill: true,
                });
            }
            entry_c.set_text("");
            tb_c.set_visible(false);
            canvas_c.grab_focus();
            canvas_c.queue_draw();
        });
    }

    OverlayToolbarHandles {
        root_overlay,
        canvas,
        text_box,
        text_entry,
        toolbar,
        tool_buttons,
        show_toast,
        do_ocr,
        do_qr,
        finish_pin,
        finish_copy,
        finish_save,
        finish_cancel,
    }
}

fn append_toolbar_sep(toolbar: &gtk4::Box) {
    let sep = gtk4::Separator::new(gtk4::Orientation::Vertical);
    sep.add_css_class("nd-capture-sep");
    toolbar.append(&sep);
}
