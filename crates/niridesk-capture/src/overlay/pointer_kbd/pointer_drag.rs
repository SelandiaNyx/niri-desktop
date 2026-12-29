//! Pointer motion, left-drag selection/annotation/move, and right-click cancel controllers
//! using weak GTK widget references and finite/bounded input guards.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4_layer_shell::LayerShell;

use super::{
    MAX_FREEHAND_POINTS, clamp_text_box_origin, compute_callout_radius, is_finite_pair,
};
use crate::annotations::{AnnotationShape, Point, RedactionMode, ToolKind};
use crate::niri_snap::{DEFAULT_SNAP_THRESHOLD_PX, RectF, SnapGuides};
use crate::overlay::state::{CaptureSessionState, DraftGesture, OverlayPhase};
use crate::overlay::toolbar::OverlayToolbarHandles;

/// Sum a finite origin and offset, returning `None` if either operand or the result overflows to a
/// non-finite float (for example `f64::MAX + f64::MAX`).
pub(super) fn checked_add_point(base: Point, dx: f64, dy: f64) -> Option<Point> {
    let (x, y) = (base.x + dx, base.y + dy);
    (is_finite_pair(base.x, base.y) && is_finite_pair(dx, dy) && is_finite_pair(x, y))
        .then_some(Point::new(x, y))
}

/// Guard and clamp committed annotation stroke width into `[0.5, 64.0]`, falling back to `4.0`
/// for non-finite (`NaN`/`inf`) values so invalid state never enters the annotation document.
pub(super) fn sanitize_stroke_width(stroke_width: f64) -> f64 {
    if stroke_width.is_finite() {
        stroke_width.clamp(0.5, 64.0)
    } else {
        4.0
    }
}

pub(super) fn attach_pointer_and_drag_controllers(
    win: &gtk4::Window,
    state: &Rc<RefCell<CaptureSessionState>>,
    main_loop: &glib::MainLoop,
    ui: &OverlayToolbarHandles,
) {
    let canvas_w = ui.canvas.downgrade();
    let tb_w = ui.text_box.downgrade();
    let entry_w = ui.text_entry.downgrade();
    let toolbar_w = ui.toolbar.downgrade();
    let win_w = win.downgrade();

    // Pointer motion controller (hover snap + magnifier loupe).
    let motion = gtk4::EventControllerMotion::new();
    {
        let st_c = Rc::clone(state);
        let canvas_w = canvas_w.clone();
        motion.connect_motion(move |_ctrl, x, y| {
            if !is_finite_pair(x, y) {
                return;
            }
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
            if let Some(canvas_c) = canvas_w.upgrade() {
                canvas_c.queue_draw();
            }
        });
    }
    ui.canvas.add_controller(motion);

    // Drag gesture controller (handles both Selection drag/click AND Annotation drawing/moving).
    let drag = gtk4::GestureDrag::new();
    drag.set_button(1);
    {
        let st_c = Rc::clone(state);
        let canvas_w = canvas_w.clone();
        drag.connect_drag_begin(move |_g, sx, sy| {
            if !is_finite_pair(sx, sy) {
                return;
            }
            let Some(canvas_c) = canvas_w.upgrade() else {
                return;
            };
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
                let (mx, my) = clamp_text_box_origin(sx, sy, w, h);
                if let Some(tb_c) = tb_w.upgrade() {
                    tb_c.set_margin_start(mx);
                    tb_c.set_margin_top(my);
                    tb_c.set_visible(true);
                }
                if let Some(entry_c) = entry_w.upgrade() {
                    entry_c.set_text("");
                    entry_c.grab_focus();
                }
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
        let st_c = Rc::clone(state);
        let canvas_w = canvas_w.clone();
        drag.connect_drag_update(move |g, ox, oy| {
            if !is_finite_pair(ox, oy) {
                return;
            }
            let Some(canvas_c) = canvas_w.upgrade() else {
                return;
            };
            let w = f64::from(canvas_c.width().max(1));
            let h = f64::from(canvas_c.height().max(1));
            let mut st = st_c.borrow_mut();

            match st.draft.clone() {
                DraftGesture::Selecting { anchor, .. } => {
                    let Some(curr) = checked_add_point(anchor, ox, oy) else {
                        return;
                    };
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
                    let Some((sx, sy)) = g.start_point() else {
                        return;
                    };
                    if !is_finite_pair(sx, sy) {
                        return;
                    }
                    let Some(wpt) = checked_add_point(Point::new(sx, sy), ox, oy) else {
                        return;
                    };
                    let doc_pt = st.widget_to_doc_point(wpt, w, h);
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
                    let Some((sx, sy)) = g.start_point() else {
                        return;
                    };
                    if !is_finite_pair(sx, sy) {
                        return;
                    }
                    let Some(wpt) = checked_add_point(Point::new(sx, sy), ox, oy) else {
                        return;
                    };
                    let doc_pt = st.widget_to_doc_point(wpt, w, h);
                    if matches!(tool, ToolKind::Pen | ToolKind::Highlighter)
                        && points.len() < MAX_FREEHAND_POINTS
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
        let st_c = Rc::clone(state);
        let loop_c = main_loop.clone();
        drag.connect_drag_end(move |_g, ox, oy| {
            if !is_finite_pair(ox, oy) {
                return;
            }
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
                        let Some(end) = checked_add_point(anchor, ox, oy)
                            .or_else(|| is_finite_pair(current.x, current.y).then_some(current))
                        else {
                            return;
                        };
                        let gx0 = f64::from(frame.logical_x) + anchor.x;
                        let gy0 = f64::from(frame.logical_y) + anchor.y;
                        let gx1 = f64::from(frame.logical_x) + end.x;
                        let gy1 = f64::from(frame.logical_y) + end.y;
                        if !is_finite_pair(gx0, gy0) || !is_finite_pair(gx1, gy1) {
                            return;
                        }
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
                        if let Some(canvas_c) = canvas_w.upgrade() {
                            canvas_c.queue_draw();
                        }
                        return;
                    }

                    if let Err(err) = st.commit_selection_crop(chosen_local) {
                        st.outcome = Some(Err(err));
                        if let Some(w) = win_w.upgrade() {
                            w.close();
                        }
                        loop_c.quit();
                        return;
                    }

                    if st.enter_annotate_after_select {
                        st.phase = OverlayPhase::Annotating;
                        if let Some(canvas_c) = canvas_w.upgrade() {
                            canvas_c.set_cursor_from_name(Some("default"));
                            canvas_c.queue_draw();
                        }
                        if let Some(toolbar_c) = toolbar_w.upgrade() {
                            toolbar_c.set_visible(true);
                        }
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
                    if let Some(w) = win_w.upgrade() {
                        if crate::overlay::layer_shell_supported() {
                            w.set_keyboard_mode(gtk4_layer_shell::KeyboardMode::None);
                        }
                        w.set_visible(false);
                        w.close();
                    }
                    loop_c.quit();
                }
                DraftGesture::DrawingShape {
                    tool,
                    start,
                    current,
                    points,
                } => {
                    let color = st.color;
                    let stroke_width = sanitize_stroke_width(st.stroke_width);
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
                                radius: compute_callout_radius(stroke_width),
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
                    if let Some(canvas_c) = canvas_w.upgrade() {
                        canvas_c.queue_draw();
                    }
                }
                DraftGesture::MovingItem { .. } | DraftGesture::None => {
                    if let Some(canvas_c) = canvas_w.upgrade() {
                        canvas_c.queue_draw();
                    }
                }
            }
        });
    }
    ui.canvas.add_controller(drag);

    // Right-click cancels during Selection phase cleanly.
    let right_click = gtk4::GestureClick::new();
    right_click.set_button(3);
    {
        let st_c = Rc::clone(state);
        let cancel_c = Rc::clone(&ui.finish_cancel);
        right_click.connect_pressed(move |_, _, _, _| {
            if st_c.borrow().phase == OverlayPhase::Selecting {
                cancel_c();
            }
        });
    }
    ui.canvas.add_controller(right_click);
}
