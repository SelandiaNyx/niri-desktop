//! Keyboard shortcut controller (Esc, Ctrl+Z/Y/S/C/O/Q/P, tool hotkeys, Alt snap bypass)
//! and WM close request handler using weak widget references.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;

use crate::annotations::ToolKind;
use crate::error::CaptureError;
use crate::overlay::state::{CaptureSessionState, OverlayPhase};
use crate::overlay::toolbar::OverlayToolbarHandles;

pub(super) fn attach_keyboard_and_close_controllers(
    win: &gtk4::Window,
    state: &Rc<RefCell<CaptureSessionState>>,
    is_zh: bool,
    main_loop: &glib::MainLoop,
    ui: &OverlayToolbarHandles,
) {
    let key_ctrl = gtk4::EventControllerKey::new();
    {
        let st_c = Rc::clone(state);
        let canvas_w = ui.canvas.downgrade();
        let tb_w = ui.text_box.downgrade();
        let entry_w = ui.text_entry.downgrade();
        let btns_c = Rc::clone(&ui.tool_buttons);
        let ocr_c = Rc::clone(&ui.do_ocr);
        let qr_c = Rc::clone(&ui.do_qr);
        let pin_c = Rc::clone(&ui.finish_pin);
        let copy_c = Rc::clone(&ui.finish_copy);
        let save_c = Rc::clone(&ui.finish_save);
        let cancel_c = Rc::clone(&ui.finish_cancel);
        let toast_c = Rc::clone(&ui.show_toast);

        key_ctrl.connect_key_pressed(move |_ctrl, keyval, _keycode, mods| {
            // While inline text entry is visible, let user type freely; Esc dismisses entry only.
            if let Some(tb_c) = tb_w.upgrade()
                && tb_c.is_visible()
            {
                if keyval == gdk4::Key::Escape {
                    st_c.borrow_mut().pending_text_anchor = None;
                    if let Some(entry_c) = entry_w.upgrade() {
                        entry_c.set_text("");
                    }
                    tb_c.set_visible(false);
                    if let Some(canvas_c) = canvas_w.upgrade() {
                        canvas_c.grab_focus();
                    }
                    return glib::Propagation::Stop;
                }
                return glib::Propagation::Proceed;
            }

            if keyval == gdk4::Key::Alt_L || keyval == gdk4::Key::Alt_R {
                st_c.borrow_mut().alt_held = true;
                if let Some(canvas_c) = canvas_w.upgrade() {
                    canvas_c.queue_draw();
                }
                return glib::Propagation::Proceed;
            }

            if keyval == gdk4::Key::Escape {
                cancel_c();
                return glib::Propagation::Stop;
            }

            let phase = st_c.borrow().phase;
            let ctrl = mods.contains(gdk4::ModifierType::CONTROL_MASK);
            let shift = mods.contains(gdk4::ModifierType::SHIFT_MASK);

            if phase == OverlayPhase::Selecting {
                match keyval {
                    gdk4::Key::a | gdk4::Key::A => {
                        let next = {
                            let mut st = st_c.borrow_mut();
                            st.enter_annotate_after_select = !st.enter_annotate_after_select;
                            st.enter_annotate_after_select
                        };
                        toast_c(if next {
                            if is_zh { "已开启标注模式" } else { "Annotate mode ON" }
                        } else if is_zh {
                            "已切换即时截图"
                        } else {
                            "Instant capture mode"
                        });
                        if let Some(canvas_c) = canvas_w.upgrade() {
                            canvas_c.queue_draw();
                        }
                        return glib::Propagation::Stop;
                    }
                    gdk4::Key::o | gdk4::Key::O => {
                        let next = {
                            let mut st = st_c.borrow_mut();
                            st.ocr_on_select = !st.ocr_on_select;
                            st.ocr_on_select
                        };
                        toast_c(if next {
                            if is_zh { "已开启 OCR 文字识别" } else { "OCR mode ON" }
                        } else if is_zh {
                            "已关闭 OCR 模式"
                        } else {
                            "OCR mode OFF"
                        });
                        if let Some(canvas_c) = canvas_w.upgrade() {
                            canvas_c.queue_draw();
                        }
                        return glib::Propagation::Stop;
                    }
                    _ => return glib::Propagation::Proceed,
                }
            }

            // Annotating phase shortcuts
            if ctrl {
                match keyval {
                    gdk4::Key::z | gdk4::Key::Z => {
                        let mut st = st_c.borrow_mut();
                        let changed = if shift { st.doc.redo() } else { st.doc.undo() };
                        if changed {
                            st.rebuild_redacted_cache();
                            if let Some(canvas_c) = canvas_w.upgrade() {
                                canvas_c.queue_draw();
                            }
                        }
                        return glib::Propagation::Stop;
                    }
                    gdk4::Key::y | gdk4::Key::Y => {
                        let mut st = st_c.borrow_mut();
                        if st.doc.redo() {
                            st.rebuild_redacted_cache();
                            if let Some(canvas_c) = canvas_w.upgrade() {
                                canvas_c.queue_draw();
                            }
                        }
                        return glib::Propagation::Stop;
                    }
                    gdk4::Key::s | gdk4::Key::S => {
                        save_c();
                        return glib::Propagation::Stop;
                    }
                    gdk4::Key::c | gdk4::Key::C => {
                        copy_c();
                        return glib::Propagation::Stop;
                    }
                    gdk4::Key::o | gdk4::Key::O => {
                        ocr_c();
                        return glib::Propagation::Stop;
                    }
                    gdk4::Key::q | gdk4::Key::Q => {
                        qr_c();
                        return glib::Propagation::Stop;
                    }
                    gdk4::Key::p | gdk4::Key::P => {
                        pin_c();
                        return glib::Propagation::Stop;
                    }
                    _ => {}
                }
            }

            if keyval == gdk4::Key::Return || keyval == gdk4::Key::KP_Enter {
                copy_c();
                return glib::Propagation::Stop;
            }
            if keyval == gdk4::Key::Delete || keyval == gdk4::Key::BackSpace {
                let mut st = st_c.borrow_mut();
                if st.doc.delete_selected() {
                    st.rebuild_redacted_cache();
                    if let Some(canvas_c) = canvas_w.upgrade() {
                        canvas_c.queue_draw();
                    }
                }
                return glib::Propagation::Stop;
            }

            let switched_tool = match keyval {
                gdk4::Key::v | gdk4::Key::V => Some(ToolKind::Select),
                gdk4::Key::r | gdk4::Key::R => Some(ToolKind::Rectangle),
                gdk4::Key::e | gdk4::Key::E => Some(ToolKind::Ellipse),
                gdk4::Key::a | gdk4::Key::A => Some(ToolKind::Arrow),
                gdk4::Key::p | gdk4::Key::P => Some(ToolKind::Pen),
                gdk4::Key::h | gdk4::Key::H => Some(ToolKind::Highlighter),
                gdk4::Key::x | gdk4::Key::X => Some(ToolKind::Pixelate),
                gdk4::Key::b | gdk4::Key::B => Some(ToolKind::Blur),
                gdk4::Key::n | gdk4::Key::N => Some(ToolKind::Callout),
                gdk4::Key::t | gdk4::Key::T => Some(ToolKind::Text),
                _ => None,
            };
            if let Some(tool) = switched_tool {
                st_c.borrow_mut().tool = tool;
                for (k, b_w) in btns_c.borrow().iter() {
                    if let Some(b) = b_w.upgrade() {
                        if *k == tool {
                            b.add_css_class("active");
                        } else {
                            b.remove_css_class("active");
                        }
                    }
                }
                if let Some(canvas_c) = canvas_w.upgrade() {
                    canvas_c.queue_draw();
                }
                return glib::Propagation::Stop;
            }

            glib::Propagation::Proceed
        });
    }
    {
        let st_c = Rc::clone(state);
        let canvas_w = ui.canvas.downgrade();
        key_ctrl.connect_key_released(move |_ctrl, keyval, _keycode, _mods| {
            if keyval == gdk4::Key::Alt_L || keyval == gdk4::Key::Alt_R {
                st_c.borrow_mut().alt_held = false;
                if let Some(canvas_c) = canvas_w.upgrade() {
                    canvas_c.queue_draw();
                }
            }
        });
    }
    win.add_controller(key_ctrl);

    // Ensure closing via WM button quits the main loop cleanly as cancelled.
    {
        let st_c = Rc::clone(state);
        let loop_c = main_loop.clone();
        win.connect_close_request(move |_| {
            let mut st = st_c.borrow_mut();
            if st.outcome.is_none() {
                st.outcome = Some(Err(CaptureError::Cancelled));
            }
            loop_c.quit();
            glib::Propagation::Proceed
        });
    }
}
