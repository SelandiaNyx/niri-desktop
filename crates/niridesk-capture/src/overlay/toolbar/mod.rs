//! Floating vector annotation toolbar, toast notification pill, inline text entry,
//! and action closures (async OCR/QR, Pin, Copy, Save, Cancel) for the capture overlay.
//!
//! Decomposed into cohesive submodules:
//! - `toast_and_scan`: Destroy-guarded weak toast pill, scan guard, and text sanitization helpers.
//! - `palette_controls`: Tool/swatch/stroke/undo/redo buttons and inline text annotation entry.
//! - `actions`: Single-shot finish closures, weak-ref window close, async OCR/QR, and action buttons.
//! - `tests`: Inline text Bidi/control sanitization and non-finite font-size clamping tests.
//!
//! Does NOT own pointer/keyboard event routing (`pointer_kbd.rs`) or Cairo painting (`canvas_render.rs`).

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::UiLocale;

use crate::annotations::ToolKind;
use crate::theme::CaptureTheme;

use super::state::{CaptureSessionState, OverlayPhase};

mod actions;
mod palette_controls;
mod toast_and_scan;

#[cfg(test)]
mod tests;

pub(super) type ToolButtonsRef = Rc<RefCell<Vec<(ToolKind, glib::WeakRef<gtk4::Button>)>>>;

pub(super) struct OverlayToolbarHandles {
    pub root_overlay: gtk4::Overlay,
    pub canvas: gtk4::DrawingArea,
    pub text_box: gtk4::Box,
    pub text_entry: gtk4::Entry,
    pub toolbar: gtk4::Box,
    pub tool_buttons: ToolButtonsRef,
    pub show_toast: Rc<dyn Fn(&str)>,
    pub do_ocr: Rc<dyn Fn()>,
    pub do_qr: Rc<dyn Fn()>,
    pub finish_pin: Rc<dyn Fn()>,
    pub finish_copy: Rc<dyn Fn()>,
    pub finish_save: Rc<dyn Fn()>,
    pub finish_cancel: Rc<dyn Fn()>,
}

pub(super) fn append_toolbar_sep(toolbar: &gtk4::Box) {
    let sep = gtk4::Separator::new(gtk4::Orientation::Vertical);
    sep.add_css_class("nd-capture-sep");
    toolbar.append(&sep);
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

    let toast_scan = toast_and_scan::build_toast_and_scan(win, &root_overlay);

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

    let tool_buttons = palette_controls::populate_palette_controls(
        &toolbar,
        &canvas,
        &text_box,
        &text_entry,
        state,
        capture_theme,
        locale,
        is_zh,
    );

    append_toolbar_sep(&toolbar);

    let action_handles = actions::build_action_controls(
        win,
        &toolbar,
        state,
        main_loop,
        &toast_scan,
        locale,
        is_zh,
    );

    OverlayToolbarHandles {
        root_overlay,
        canvas,
        text_box,
        text_entry,
        toolbar,
        tool_buttons,
        show_toast: toast_scan.show_toast,
        do_ocr: action_handles.do_ocr,
        do_qr: action_handles.do_qr,
        finish_pin: action_handles.finish_pin,
        finish_copy: action_handles.finish_copy,
        finish_save: action_handles.finish_save,
        finish_cancel: action_handles.finish_cancel,
    }
}
