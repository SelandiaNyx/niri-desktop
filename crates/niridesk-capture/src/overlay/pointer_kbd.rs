//! Pointer motion/drag/right-click gestures, keyboard shortcuts, draw callback,
//! and WM close request handling for the interactive capture overlay.
//!
//! Does NOT build GTK toolbar widgets (`toolbar/`) or run deferred post-close exports (`ui_driver.rs`).

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4_layer_shell::LayerShell;

use crate::annotations::{AnnotationShape, Point, RedactionMode, ToolKind};
use crate::error::CaptureError;
use crate::niri_snap::{DEFAULT_SNAP_THRESHOLD_PX, RectF, SnapGuides};
use crate::theme::CaptureTheme;

use super::canvas_render::draw_overlay_frame;
use super::state::{CaptureSessionState, DraftGesture, OverlayPhase};
use super::toolbar::OverlayToolbarHandles;

pub(super) fn attach_overlay_controllers(
    win: &gtk4::Window,
    state: &Rc<RefCell<CaptureSessionState>>,
    capture_theme: &CaptureTheme,
    main_loop: &glib::MainLoop,
    ui: &OverlayToolbarHandles,
) {
    let canvas = ui.canvas.clone();
    let text_box = ui.text_box.clone();
    let text_entry = ui.text_entry.clone();
    let toolbar = ui.toolbar.clone();
    let tool_buttons = Rc::clone(&ui.tool_buttons);
    let show_toast = Rc::clone(&ui.show_toast);
    let do_ocr = Rc::clone(&ui.do_ocr);
    let do_qr = Rc::clone(&ui.do_qr);
    let do_pin = Rc::clone(&ui.finish_pin);
    let finish_copy = Rc::clone(&ui.finish_copy);
    let finish_save = Rc::clone(&ui.finish_save);
    let finish_cancel = Rc::clone(&ui.finish_cancel);
    let state = Rc::clone(state);
    let win = win.clone();
    let main_loop = main_loop.clone();
    let capture_theme = capture_theme.clone();
    let is_zh = capture_theme.is_zh();

    // DrawingArea render callback.
    {
        let st_c = Rc::clone(&state);
        let theme_c = capture_theme.clone();
        canvas.set_draw_func(move |_area, cr, width, height| {
            let st = st_c.borrow();
            let _ = draw_overlay_frame(cr, &st, &theme_c, f64::from(width), f64::from(height));
        });
    }

    // Pointer motion controller (hover snap + magnifier loupe).
    let motion = gtk4::EventControllerMotion::new();
    {
        let st_c = Rc::clone(&state);
        let canvas_c = canvas.clone();
        motion.connect_motion(move |_ctrl, x, y| {
            let mut st = st_c.borrow_mut();
            st.cursor = Some(Point::new(x, y));
            if st.phase == OverlayPhase::Selecting
                && matches!(st.draft, DraftGesture::None)
                && let Some(ref frame) = st.full_frame
            {
                let gx = f64::from(frame.logical_x) + x;
                let gy = f64::from(frame.logical_y) + y;
                st.hovered_target = st.snap_solver.hover_target(gx, gy).cloned();
            }
            canvas_c.queue_draw();
        });
    }
    canvas.add_controller(motion);

    // Drag gesture controller (handles both Selection drag/click AND Annotation drawing/moving).
    let drag = gtk4::GestureDrag::new();
    drag.set_button(1);
    {
        let st_c = Rc::clone(&state);
        let canvas_c = canvas.clone();
        let tb_c = text_box.clone();
        let entry_c = text_entry.clone();
        drag.connect_drag_begin(move |_g, sx, sy| {
            let w = f64::from(canvas_c.width().max(1));
            let h = f64::from(canvas_c.height().max(1));
            let mut st = st_c.borrow_mut();

            if st.phase == OverlayPhase::Selecting {
                st.draft = DraftGesture::Selecting {
                    anchor: Point::new(sx, sy),
                    current: Point::new(sx, sy),
                    moved: false,
                };
                canvas_c.queue_draw();
                return;
            }

            // Annotating phase
            let doc_pt = st.widget_to_doc_point(Point::new(sx, sy), w, h);
            let active_tool = st.tool;
            if active_tool == ToolKind::Text {
                st.pending_text_anchor = Some(doc_pt);
                tb_c.set_margin_start((sx.round() as i32).clamp(12, (w as i32 - 260).max(12)));
                tb_c.set_margin_top((sy.round() as i32).clamp(12, (h as i32 - 64).max(12)));
                entry_c.set_text("");
                tb_c.set_visible(true);
                entry_c.grab_focus();
                return;
            }

            if active_tool == ToolKind::Select {
                let hit = st.doc.hit_test_topmost(doc_pt, 10.0);
                st.doc.select(hit);
                if hit.is_some() {
                    st.doc.snapshot_for_undo();
                    st.draft = DraftGesture::MovingItem { last_pt: doc_pt };
                } else {
                    st.draft = DraftGesture::None;
                }
                canvas_c.queue_draw();
                return;
            }

            st.draft = DraftGesture::DrawingShape {
                tool: active_tool,
                start: doc_pt,
                current: doc_pt,
                points: vec![doc_pt],
            };
            canvas_c.queue_draw();
        });
    }

    {
        let st_c = Rc::clone(&state);
        let canvas_c = canvas.clone();
        drag.connect_drag_update(move |_g, ox, oy| {
            let w = f64::from(canvas_c.width().max(1));
            let h = f64::from(canvas_c.height().max(1));
            let mut st = st_c.borrow_mut();

            match st.draft.clone() {
                DraftGesture::Selecting { anchor, .. } => {
                    let curr = Point::new(anchor.x + ox, anchor.y + oy);
                    let moved = ox.hypot(oy) >= 4.0;
                    st.cursor = Some(curr);
                    if moved && let Some(ref frame) = st.full_frame {
                        let gx0 = f64::from(frame.logical_x) + anchor.x;
                        let gy0 = f64::from(frame.logical_y) + anchor.y;
                        let gx1 = f64::from(frame.logical_x) + curr.x;
                        let gy1 = f64::from(frame.logical_y) + curr.y;
                        let res = st.snap_solver.snap_drag_rect(
                            gx0,
                            gy0,
                            gx1,
                            gy1,
                            DEFAULT_SNAP_THRESHOLD_PX,
                            !st.alt_held,
                        );
                        st.active_guides = SnapGuides {
                            vertical_x: res
                                .guides
                                .vertical_x
                                .into_iter()
                                .map(|vx| vx - f64::from(frame.logical_x))
                                .collect(),
                            horizontal_y: res
                                .guides
                                .horizontal_y
                                .into_iter()
                                .map(|hy| hy - f64::from(frame.logical_y))
                                .collect(),
                        };
                    }
                    st.draft = DraftGesture::Selecting {
                        anchor,
                        current: curr,
                        moved,
                    };
                    canvas_c.queue_draw();
                }
                DraftGesture::MovingItem { last_pt } => {
                    let Some((sx, sy)) = _g.start_point() else {
                        return;
                    };
                    let doc_pt = st.widget_to_doc_point(Point::new(sx + ox, sy + oy), w, h);
                    let dx = doc_pt.x - last_pt.x;
                    let dy = doc_pt.y - last_pt.y;
                    let moved_redaction = st
                        .doc
                        .selected_index()
                        .and_then(|i| st.doc.items().get(i))
                        .is_some_and(|item| matches!(item.shape, AnnotationShape::Redaction { .. }));
                    st.doc.translate_selected(dx, dy);
                    st.draft = DraftGesture::MovingItem { last_pt: doc_pt };
                    if moved_redaction {
                        st.rebuild_redacted_cache();
                    }
                    canvas_c.queue_draw();
                }
                DraftGesture::DrawingShape {
                    tool,
                    start,
                    mut points,
                    ..
                } => {
                    let Some((sx, sy)) = _g.start_point() else {
                        return;
                    };
                    let doc_pt = st.widget_to_doc_point(Point::new(sx + ox, sy + oy), w, h);
                    if matches!(tool, ToolKind::Pen | ToolKind::Highlighter)
                        && points.last().is_none_or(|p| p.dist(doc_pt) >= 2.0)
                    {
                        points.push(doc_pt);
                    }
                    let is_redact = matches!(tool, ToolKind::Pixelate | ToolKind::Blur);
                    st.draft = DraftGesture::DrawingShape {
                        tool,
                        start,
                        current: doc_pt,
                        points,
                    };
                    if is_redact {
                        st.rebuild_redacted_cache();
                    }
                    canvas_c.queue_draw();
                }
                DraftGesture::None => {}
            }
        });
    }

    {
        let st_c = Rc::clone(&state);
        let canvas_c = canvas.clone();
        let toolbar_c = toolbar.clone();
        let win_c = win.clone();
        let loop_c = main_loop.clone();
        drag.connect_drag_end(move |_g, ox, oy| {
            let mut st = st_c.borrow_mut();
            let draft = std::mem::replace(&mut st.draft, DraftGesture::None);

            match draft {
                DraftGesture::Selecting {
                    anchor,
                    current,
                    moved,
                } => {
                    st.active_guides = SnapGuides::default();
                    let Some(ref frame) = st.full_frame else {
                        return;
                    };
                    let chosen_local = if moved {
                        let gx0 = f64::from(frame.logical_x) + anchor.x;
                        let gy0 = f64::from(frame.logical_y) + anchor.y;
                        let gx1 = f64::from(frame.logical_x) + (anchor.x + ox);
                        let gy1 = f64::from(frame.logical_y) + (anchor.y + oy);
                        let snapped = st.snap_solver.snap_drag_rect(
                            gx0,
                            gy0,
                            gx1,
                            gy1,
                            DEFAULT_SNAP_THRESHOLD_PX,
                            !st.alt_held,
                        );
                        RectF::new(
                            snapped.rect.x - f64::from(frame.logical_x),
                            snapped.rect.y - f64::from(frame.logical_y),
                            snapped.rect.width,
                            snapped.rect.height,
                        )
                    } else if let Some(ref hovered) = st.hovered_target {
                        RectF::new(
                            hovered.rect.x - f64::from(frame.logical_x),
                            hovered.rect.y - f64::from(frame.logical_y),
                            hovered.rect.width,
                            hovered.rect.height,
                        )
                    } else {
                        let _ = current;
                        RectF::new(
                            0.0,
                            0.0,
                            f64::from(frame.logical_width),
                            f64::from(frame.logical_height),
                        )
                    };

                    if chosen_local.width < 4.0 || chosen_local.height < 4.0 {
                        canvas_c.queue_draw();
                        return;
                    }

                    if let Err(err) = st.commit_selection_crop(chosen_local) {
                        st.outcome = Some(Err(err));
                        win_c.close();
                        loop_c.quit();
                        return;
                    }

                    if st.enter_annotate_after_select {
                        st.phase = OverlayPhase::Annotating;
                        canvas_c.set_cursor_from_name(Some("default"));
                        toolbar_c.set_visible(true);
                        canvas_c.queue_draw();
                        return;
                    }

                    // Non-annotated fast path: dismiss fullscreen exclusive overlay FIRST, then run
                    // OCR / QR / Save / Copy / Pin cleanly after `main_loop.run()` returns.
                    match st.render_final_surface() {
                        Ok(surf) => {
                            st.deferred_immediate_surface = Some(surf);
                        }
                        Err(err) => {
                            st.outcome = Some(Err(err));
                        }
                    }
                    if gtk4_layer_shell::is_supported() {
                        win_c.set_keyboard_mode(gtk4_layer_shell::KeyboardMode::None);
                    }
                    win_c.set_visible(false);
                    win_c.close();
                    loop_c.quit();
                }
                DraftGesture::DrawingShape {
                    tool,
                    start,
                    current,
                    points,
                } => {
                    let color = st.color;
                    let stroke_width = st.stroke_width;
                    let maybe_shape = match tool {
                        ToolKind::Rectangle => {
                            let r = RectF::from_points(start.x, start.y, current.x, current.y);
                            (r.width >= 3.0 && r.height >= 3.0).then_some(
                                AnnotationShape::Rectangle {
                                    rect: r,
                                    color,
                                    stroke_width,
                                    filled: false,
                                },
                            )
                        }
                        ToolKind::Ellipse => {
                            let r = RectF::from_points(start.x, start.y, current.x, current.y);
                            (r.width >= 3.0 && r.height >= 3.0).then_some(
                                AnnotationShape::Ellipse {
                                    rect: r,
                                    color,
                                    stroke_width,
                                    filled: false,
                                },
                            )
                        }
                        ToolKind::Arrow => {
                            (start.dist(current) >= 4.0).then_some(AnnotationShape::Arrow {
                                start,
                                end: current,
                                color,
                                stroke_width,
                            })
                        }
                        ToolKind::Pen => (!points.is_empty()).then_some(AnnotationShape::Pen {
                            points,
                            color,
                            stroke_width,
                        }),
                        ToolKind::Highlighter => {
                            (!points.is_empty()).then_some(AnnotationShape::Highlighter {
                                points,
                                color,
                                stroke_width,
                            })
                        }
                        ToolKind::Pixelate => {
                            let r = RectF::from_points(start.x, start.y, current.x, current.y);
                            (r.width >= 4.0 && r.height >= 4.0).then_some(
                                AnnotationShape::Redaction {
                                    rect: r,
                                    mode: RedactionMode::Pixelate { block_size: 12 },
                                },
                            )
                        }
                        ToolKind::Blur => {
                            let r = RectF::from_points(start.x, start.y, current.x, current.y);
                            (r.width >= 4.0 && r.height >= 4.0).then_some(
                                AnnotationShape::Redaction {
                                    rect: r,
                                    mode: RedactionMode::Blur { radius: 8 },
                                },
                            )
                        }
                        ToolKind::Callout => {
                            let number = st.doc.next_callout_number();
                            let tail = (start.dist(current) >= 18.0).then_some(current);
                            Some(AnnotationShape::Callout {
                                number,
                                center: start,
                                tail,
                                radius: (stroke_width * 1.4 + 10.0).clamp(13.0, 24.0),
                                color,
                            })
                        }
                        ToolKind::Select | ToolKind::Text => None,
                    };

                    if let Some(shape) = maybe_shape {
                        let is_redact = matches!(shape, AnnotationShape::Redaction { .. });
                        st.doc.push(shape);
                        if is_redact {
                            st.rebuild_redacted_cache();
                        }
                    } else if matches!(tool, ToolKind::Pixelate | ToolKind::Blur) {
                        st.rebuild_redacted_cache();
                    }
                    canvas_c.queue_draw();
                }
                DraftGesture::MovingItem { .. } | DraftGesture::None => {
                    canvas_c.queue_draw();
                }
            }
        });
    }
    canvas.add_controller(drag);

    // Right-click cancels during Selection phase cleanly.
    let right_click = gtk4::GestureClick::new();
    right_click.set_button(3);
    {
        let st_c = Rc::clone(&state);
        let cancel_c = Rc::clone(&finish_cancel);
        right_click.connect_pressed(move |_, _, _, _| {
            if st_c.borrow().phase == OverlayPhase::Selecting {
                cancel_c();
            }
        });
    }
    canvas.add_controller(right_click);

    // Keyboard shortcuts controller (Esc, Ctrl+Z/Y, Ctrl+S/C/O, tool hotkeys, Alt magnetic bypass).
    let key_ctrl = gtk4::EventControllerKey::new();
    {
        let st_c = Rc::clone(&state);
        let canvas_c = canvas.clone();
        let tb_c = text_box.clone();
        let entry_c = text_entry.clone();
        let btns_c = Rc::clone(&tool_buttons);
        let ocr_c = Rc::clone(&do_ocr);
        let qr_c = Rc::clone(&do_qr);
        let pin_c = Rc::clone(&do_pin);
        let copy_c = Rc::clone(&finish_copy);
        let save_c = Rc::clone(&finish_save);
        let cancel_c = Rc::clone(&finish_cancel);
        let toast_c = Rc::clone(&show_toast);

        key_ctrl.connect_key_pressed(move |_ctrl, keyval, _keycode, mods| {
            // While inline text entry is visible, let user type freely; Esc dismisses entry only.
            if tb_c.is_visible() {
                if keyval == gdk4::Key::Escape {
                    st_c.borrow_mut().pending_text_anchor = None;
                    entry_c.set_text("");
                    tb_c.set_visible(false);
                    canvas_c.grab_focus();
                    return glib::Propagation::Stop;
                }
                return glib::Propagation::Proceed;
            }

            if keyval == gdk4::Key::Alt_L || keyval == gdk4::Key::Alt_R {
                st_c.borrow_mut().alt_held = true;
                canvas_c.queue_draw();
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
                        canvas_c.queue_draw();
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
                        canvas_c.queue_draw();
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
                            canvas_c.queue_draw();
                        }
                        return glib::Propagation::Stop;
                    }
                    gdk4::Key::y | gdk4::Key::Y => {
                        let mut st = st_c.borrow_mut();
                        if st.doc.redo() {
                            st.rebuild_redacted_cache();
                            canvas_c.queue_draw();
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
                    canvas_c.queue_draw();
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
                canvas_c.queue_draw();
                return glib::Propagation::Stop;
            }

            glib::Propagation::Proceed
        });
    }
    {
        let st_c = Rc::clone(&state);
        let canvas_c = canvas.clone();
        key_ctrl.connect_key_released(move |_ctrl, keyval, _keycode, _mods| {
            if keyval == gdk4::Key::Alt_L || keyval == gdk4::Key::Alt_R {
                st_c.borrow_mut().alt_held = false;
                canvas_c.queue_draw();
            }
        });
    }
    win.add_controller(key_ctrl);

    // Ensure closing via WM button quits the main loop cleanly as cancelled.
    {
        let st_c = Rc::clone(&state);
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
