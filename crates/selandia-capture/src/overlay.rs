//! Frozen-frame fullscreen GTK4 + `gtk4-layer-shell` interactive capture & annotation overlay
//! (`namespace = "selandia-capture"`, `Layer::Overlay`, `KeyboardMode::Exclusive`) plus standalone
//! image editor (`selandia-capture edit <FILE>`).

use std::cell::RefCell;
use std::f64::consts::PI;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use cairo::{Context, ImageSurface, Operator};
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use selandia_wayland::{CaptureRegion, CapturedFrame};

use crate::annotations::{
    ANNOTATION_SWATCHES, AnnotationDocument, AnnotationShape, Point, RedactionMode, Rgba,
    STROKE_WIDTH_PRESETS, ToolKind, build_redacted_base_surface, paint_annotation_shape,
    paint_selection_highlight, render_annotated_surface, rounded_rect_path,
};
use crate::cli::{CaptureResult, DimensionsJson, GeometryJson, RegionArgs, SaveTarget};
use crate::error::CaptureError;
use crate::niri_snap::{DEFAULT_SNAP_THRESHOLD_PX, RectF, SnapGuides, SnapSolver, SnapTarget};
use crate::output::{
    captured_frame_to_surface, copy_png_to_clipboard, load_image_file_to_surface,
    resolve_save_path, run_ocr_on_png_bytes, surface_to_png_bytes, unique_screenshot_path,
    default_screenshots_dir, write_bytes_atomic,
};
use crate::theme::CaptureTheme;

/// Layer-shell surface namespace for Niri blur/layer rules.
pub const LAYER_SHELL_NAMESPACE: &str = "selandia-capture";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OverlayPhase {
    Selecting,
    Annotating,
}

#[derive(Debug, Clone)]
enum DraftGesture {
    None,
    /// Dragging a selection box on the frozen screen (anchor in overlay-local logical coordinates).
    Selecting {
        anchor: Point,
        current: Point,
        moved: bool,
    },
    /// Dragging a selected annotation item in `ToolKind::Select`.
    MovingItem {
        last_pt: Point,
    },
    /// Drawing a shape in selection-local logical coordinates.
    DrawingShape {
        tool: ToolKind,
        start: Point,
        current: Point,
        points: Vec<Point>,
    },
}

struct CaptureSessionState {
    phase: OverlayPhase,
    is_standalone_edit: bool,
    mode_name: String,

    // Full frozen frame (used in `region` mode)
    full_frame: Option<CapturedFrame>,
    full_surface: Option<ImageSurface>,
    snap_solver: SnapSolver,

    // Pointer & magnetic snap state in overlay-local logical coordinates
    cursor: Option<Point>,
    hovered_target: Option<SnapTarget>,
    active_guides: SnapGuides,
    alt_held: bool,

    // Committed region (in overlay-local logical coordinates) & cropped physical base surface
    selection_local: RectF,
    selection_global: Option<CaptureRegion>,
    crop_base_surface: Option<ImageSurface>,
    cached_redacted_surface: Option<ImageSurface>,

    // Annotation document & active tool settings
    doc: AnnotationDocument,
    tool: ToolKind,
    color: Rgba,
    stroke_width: f64,
    draft: DraftGesture,
    pending_text_anchor: Option<Point>,

    // Requested behaviors & outputs
    enter_annotate_after_select: bool,
    ocr_on_select: bool,
    copy_on_finish: bool,
    save_target: SaveTarget,
    ocr_lang: Option<String>,

    // Result populated right before quitting GLib MainLoop
    outcome: Option<Result<CaptureResult, CaptureError>>,
}

impl CaptureSessionState {
    fn current_canvas_rect(&self, widget_w: f64, widget_h: f64) -> RectF {
        if self.is_standalone_edit {
            let Some(ref surf) = self.crop_base_surface else {
                return RectF::new(0.0, 0.0, widget_w.max(1.0), widget_h.max(1.0));
            };
            let img_w = f64::from(surf.width().max(1));
            let img_h = f64::from(surf.height().max(1));
            let pad_x = 24.0;
            let pad_top = 20.0;
            let pad_bottom = 84.0;
            let avail_w = (widget_w - pad_x * 2.0).max(64.0);
            let avail_h = (widget_h - pad_top - pad_bottom).max(64.0);
            let scale = (avail_w / img_w).min(avail_h / img_h).min(1.0);
            let draw_w = img_w * scale;
            let draw_h = img_h * scale;
            let x = (widget_w - draw_w) * 0.5;
            let y = pad_top + (avail_h - draw_h) * 0.5;
            RectF::new(x, y, draw_w, draw_h)
        } else {
            self.selection_local
        }
    }

    fn logical_doc_size(&self) -> (f64, f64) {
        if self.is_standalone_edit
            && let Some(ref surf) = self.crop_base_surface
        {
            return (
                f64::from(surf.width().max(1)),
                f64::from(surf.height().max(1)),
            );
        }
        (
            self.selection_local.width.max(1.0),
            self.selection_local.height.max(1.0),
        )
    }

    fn widget_to_doc_point(&self, pt: Point, widget_w: f64, widget_h: f64) -> Point {
        let canvas = self.current_canvas_rect(widget_w, widget_h);
        let (doc_w, doc_h) = self.logical_doc_size();
        let nx = (pt.x - canvas.x) / canvas.width.max(1.0);
        let ny = (pt.y - canvas.y) / canvas.height.max(1.0);
        Point::new((nx * doc_w).clamp(0.0, doc_w), (ny * doc_h).clamp(0.0, doc_h))
    }

    fn rebuild_redacted_cache(&mut self) {
        let Some(ref base) = self.crop_base_surface else {
            self.cached_redacted_surface = None;
            return;
        };
        let (doc_w, doc_h) = self.logical_doc_size();
        let draft_redaction = match &self.draft {
            DraftGesture::DrawingShape {
                tool: ToolKind::Pixelate,
                start,
                current,
                ..
            } => Some((
                RectF::from_points(start.x, start.y, current.x, current.y),
                RedactionMode::Pixelate { block_size: 12 },
            )),
            DraftGesture::DrawingShape {
                tool: ToolKind::Blur,
                start,
                current,
                ..
            } => Some((
                RectF::from_points(start.x, start.y, current.x, current.y),
                RedactionMode::Blur { radius: 8 },
            )),
            _ => None,
        };
        if !self.doc.has_redactions() && draft_redaction.is_none() {
            self.cached_redacted_surface = None;
            return;
        }
        if let Ok(redacted) =
            build_redacted_base_surface(base, self.doc.items(), draft_redaction, doc_w, doc_h)
        {
            self.cached_redacted_surface = Some(redacted);
        }
    }

    fn render_final_png(&self) -> Result<(Vec<u8>, u32, u32), CaptureError> {
        let base = self
            .crop_base_surface
            .as_ref()
            .ok_or_else(|| CaptureError::Image("no image surface ready for export".into()))?;
        let (doc_w, doc_h) = self.logical_doc_size();
        let rendered = render_annotated_surface(base, &self.doc, doc_w, doc_h)?;
        let w = rendered.width().max(0) as u32;
        let h = rendered.height().max(0) as u32;
        let bytes = surface_to_png_bytes(&rendered)?;
        Ok((bytes, w, h))
    }

    fn commit_selection_crop(&mut self, local_rect: RectF) -> Result<(), CaptureError> {
        let frame = self
            .full_frame
            .as_ref()
            .ok_or_else(|| CaptureError::Image("missing frozen capture frame".into()))?;
        let clamped = RectF::new(
            local_rect.x.clamp(0.0, f64::from(frame.logical_width.saturating_sub(1))),
            local_rect.y.clamp(0.0, f64::from(frame.logical_height.saturating_sub(1))),
            local_rect.width.clamp(4.0, f64::from(frame.logical_width)),
            local_rect.height.clamp(4.0, f64::from(frame.logical_height)),
        );
        let global_region = CaptureRegion::new(
            frame.logical_x + clamped.x.round() as i32,
            frame.logical_y + clamped.y.round() as i32,
            clamped.width.round().max(1.0) as u32,
            clamped.height.round().max(1.0) as u32,
        );
        let cropped = frame.crop_logical(global_region)?;
        let surf = captured_frame_to_surface(&cropped)?;
        self.selection_local = clamped;
        self.selection_global = Some(global_region);
        self.crop_base_surface = Some(surf);
        self.cached_redacted_surface = None;
        Ok(())
    }
}

/// Launch the frozen-frame fullscreen GTK4 + `gtk4-layer-shell` overlay for `selandia-capture region`.
pub fn run_region_overlay(
    frame: CapturedFrame,
    snap_solver: SnapSolver,
    args: &RegionArgs,
) -> Result<CaptureResult, CaptureError> {
    gtk4::init().map_err(|_| CaptureError::NoDisplay)?;
    let display = gdk4::Display::default().ok_or(CaptureError::NoDisplay)?;
    let capture_theme = CaptureTheme::load_active();
    install_capture_css(&display, &capture_theme);

    let full_surface = captured_frame_to_surface(&frame)?;
    let accent_rgba = Rgba::from_design_rgb(capture_theme.theme.roles.accent);

    let win = gtk4::Window::new();
    win.set_decorated(false);
    win.add_css_class("nyx-capture-window");
    win.set_default_size(frame.logical_width as i32, frame.logical_height as i32);

    if gtk4_layer_shell::is_supported() {
        win.init_layer_shell();
        win.set_namespace(Some(LAYER_SHELL_NAMESPACE));
        win.set_layer(Layer::Overlay);
        win.set_keyboard_mode(KeyboardMode::Exclusive);
        win.set_exclusive_zone(-1);
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            win.set_anchor(edge, true);
            win.set_margin(edge, 0);
        }
        if let Some(mon) = resolve_gdk_monitor(&display, frame.output_name.as_deref()) {
            win.set_monitor(Some(&mon));
        }
    }

    let state = Rc::new(RefCell::new(CaptureSessionState {
        phase: OverlayPhase::Selecting,
        is_standalone_edit: false,
        mode_name: "region".into(),
        full_frame: Some(frame),
        full_surface: Some(full_surface),
        snap_solver,
        cursor: None,
        hovered_target: None,
        active_guides: SnapGuides::default(),
        alt_held: false,
        selection_local: RectF::default(),
        selection_global: None,
        crop_base_surface: None,
        cached_redacted_surface: None,
        doc: AnnotationDocument::new(),
        tool: ToolKind::Arrow,
        color: accent_rgba,
        stroke_width: 4.0,
        draft: DraftGesture::None,
        pending_text_anchor: None,
        enter_annotate_after_select: args.annotate,
        ocr_on_select: args.ocr,
        copy_on_finish: args.copy,
        save_target: args.save.clone(),
        ocr_lang: args.ocr_lang.clone(),
        outcome: None,
    }));

    run_overlay_ui(win, state, capture_theme)
}

/// Launch the standalone GTK4 vector annotation & privacy-redaction editor for `selandia-capture edit <FILE>`.
pub fn run_edit_window(
    file_path: &Path,
    output_path: Option<&Path>,
    copy_on_save: bool,
) -> Result<CaptureResult, CaptureError> {
    let base_surface = load_image_file_to_surface(file_path)?;
    gtk4::init().map_err(|_| CaptureError::NoDisplay)?;
    let display = gdk4::Display::default().ok_or(CaptureError::NoDisplay)?;
    let capture_theme = CaptureTheme::load_active();
    install_capture_css(&display, &capture_theme);

    let img_w = base_surface.width().max(1);
    let img_h = base_surface.height().max(1);
    let accent_rgba = Rgba::from_design_rgb(capture_theme.theme.roles.accent);

    let win = gtk4::Window::new();
    let title = format!(
        "Selandia Capture — {}",
        file_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Edit")
    );
    win.set_title(Some(&title));
    win.set_default_size((img_w + 80).clamp(920, 1800), (img_h + 140).clamp(620, 1100));

    let save_target = match output_path {
        Some(p) => SaveTarget::Path(p.to_path_buf()),
        None => SaveTarget::DefaultDir,
    };

    let state = Rc::new(RefCell::new(CaptureSessionState {
        phase: OverlayPhase::Annotating,
        is_standalone_edit: true,
        mode_name: "edit".into(),
        full_frame: None,
        full_surface: None,
        snap_solver: SnapSolver::default(),
        cursor: None,
        hovered_target: None,
        active_guides: SnapGuides::default(),
        alt_held: false,
        selection_local: RectF::new(0.0, 0.0, f64::from(img_w), f64::from(img_h)),
        selection_global: Some(CaptureRegion::new(0, 0, img_w as u32, img_h as u32)),
        crop_base_surface: Some(base_surface),
        cached_redacted_surface: None,
        doc: AnnotationDocument::new(),
        tool: ToolKind::Arrow,
        color: accent_rgba,
        stroke_width: 4.0,
        draft: DraftGesture::None,
        pending_text_anchor: None,
        enter_annotate_after_select: true,
        ocr_on_select: false,
        copy_on_finish: copy_on_save,
        save_target,
        ocr_lang: None,
        outcome: None,
    }));

    run_overlay_ui(win, state, capture_theme)
}

fn install_capture_css(display: &gdk4::Display, capture_theme: &CaptureTheme) {
    let provider = gtk4::CssProvider::new();
    provider.load_from_string(&capture_theme.build_gtk4_css());
    gtk4::style_context_add_provider_for_display(
        display,
        &provider,
        gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
}

fn resolve_gdk_monitor(display: &gdk4::Display, connector: Option<&str>) -> Option<gdk4::Monitor> {
    let model = display.monitors();
    let count = model.n_items();
    let mut first_valid: Option<gdk4::Monitor> = None;
    for idx in 0..count {
        if let Some(obj) = model.item(idx)
            && let Ok(mon) = obj.downcast::<gdk4::Monitor>()
            && mon.is_valid()
        {
            if let Some(target) = connector
                && mon.connector().as_deref() == Some(target)
            {
                return Some(mon);
            }
            if first_valid.is_none() {
                first_valid = Some(mon);
            }
        }
    }
    first_valid
}

// ============================================================================
// Unified GTK4 Overlay Canvas, Toolbar, Swatches, Input Controllers & Actions
// ============================================================================

fn run_overlay_ui(
    win: gtk4::Window,
    state: Rc<RefCell<CaptureSessionState>>,
    capture_theme: CaptureTheme,
) -> Result<CaptureResult, CaptureError> {
    let is_zh = capture_theme.is_zh();
    let main_loop = glib::MainLoop::new(None, false);

    let root_overlay = gtk4::Overlay::new();
    let canvas = gtk4::DrawingArea::new();
    canvas.set_hexpand(true);
    canvas.set_vexpand(true);
    canvas.set_can_focus(true);
    root_overlay.set_child(Some(&canvas));

    // Toast notification pill (top-center).
    let toast_label = gtk4::Label::new(None);
    toast_label.add_css_class("nyx-capture-toast");
    toast_label.set_halign(gtk4::Align::Center);
    toast_label.set_valign(gtk4::Align::Start);
    toast_label.set_margin_top(20);
    toast_label.set_visible(false);
    root_overlay.add_overlay(&toast_label);

    let show_toast = {
        let toast = toast_label.clone();
        Rc::new(move |msg: &str| {
            toast.set_text(msg);
            toast.set_visible(true);
            let toast_hide = toast.clone();
            glib::timeout_add_local_once(Duration::from_millis(2400), move || {
                toast_hide.set_visible(false);
            });
        })
    };

    // Inline text annotation entry popover.
    let text_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    text_box.add_css_class("nyx-capture-text-box");
    text_box.set_halign(gtk4::Align::Start);
    text_box.set_valign(gtk4::Align::Start);
    text_box.set_visible(false);

    let text_entry = gtk4::Entry::new();
    text_entry.add_css_class("nyx-capture-text-entry");
    text_entry.set_placeholder_text(Some(if is_zh {
        "输入标注文字，Enter 确认"
    } else {
        "Type annotation, press Enter"
    }));
    text_box.append(&text_entry);
    root_overlay.add_overlay(&text_box);

    // Floating vector annotation toolbar (bottom-center, visible in Annotating phase).
    let toolbar = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    toolbar.add_css_class("nyx-capture-toolbar");
    toolbar.set_halign(gtk4::Align::Center);
    toolbar.set_valign(gtk4::Align::End);
    toolbar.set_margin_bottom(22);
    toolbar.set_visible(state.borrow().phase == OverlayPhase::Annotating);
    root_overlay.add_overlay(&toolbar);

    // Populate tool buttons.
    let tool_buttons: Rc<RefCell<Vec<(ToolKind, gtk4::Button)>>> = Rc::new(RefCell::new(Vec::new()));
    for tool in ToolKind::ALL {
        let btn = gtk4::Button::with_label(tool.icon_glyph());
        btn.add_css_class("nyx-capture-tool");
        btn.set_tooltip_text(Some(&format!(
            "{} ({})",
            tool.label(is_zh),
            tool.shortcut_key()
        )));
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

    // Populate color swatch buttons (active theme accent + curated palette).
    let swatch_buttons: Rc<RefCell<Vec<(Rgba, gtk4::Button)>>> = Rc::new(RefCell::new(Vec::new()));
    let mut palette: Vec<(String, Rgba)> = vec![(
        if is_zh { "主题强调色" } else { "Theme Accent" }.to_string(),
        Rgba::from_design_rgb(capture_theme.theme.roles.accent),
    )];
    for (name, c) in ANNOTATION_SWATCHES {
        if !palette.iter().any(|(_, existing)| *existing == c) {
            palette.push((name.to_string(), c));
        }
    }

    for (idx, (name, swatch_rgba)) in palette.into_iter().take(7).enumerate() {
        let btn = gtk4::Button::new();
        btn.add_css_class("nyx-capture-swatch");
        btn.set_tooltip_text(Some(&name));
        let swatch_css = gtk4::CssProvider::new();
        swatch_css.load_from_string(&format!(
            "button.nyx-capture-swatch {{ background-color: {}; }}",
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
    stroke_btn.add_css_class("nyx-capture-tool");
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
    undo_btn.add_css_class("nyx-capture-tool");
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
    redo_btn.add_css_class("nyx-capture-tool");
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

    // Shared finish closures for 1-click OCR, Copy, Save, Cancel.
    let do_ocr = {
        let st_c = Rc::clone(&state);
        let toast_c = Rc::clone(&show_toast);
        Rc::new(move || {
            let (png_bytes, lang_pref) = {
                let st = st_c.borrow();
                match st.render_final_png() {
                    Ok((b, _, _)) => (b, st.ocr_lang.clone()),
                    Err(e) => {
                        toast_c(&format!("OCR render failed: {e}"));
                        return;
                    }
                }
            };
            match run_ocr_on_png_bytes(&png_bytes, lang_pref.as_deref(), true) {
                Ok(ocr) => {
                    let count = ocr.text.chars().count();
                    let msg = if count == 0 {
                        if is_zh {
                            format!("未识别到文字 ({})", ocr.language_used)
                        } else {
                            format!("No text recognized ({})", ocr.language_used)
                        }
                    } else if is_zh {
                        format!(
                            "OCR 已复制 {} 字 ({})",
                            count, ocr.language_used
                        )
                    } else {
                        format!(
                            "OCR copied {} chars ({})",
                            count, ocr.language_used
                        )
                    };
                    toast_c(&msg);
                }
                Err(err) => {
                    toast_c(&format!("OCR error: {err}"));
                }
            }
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

    // Action buttons: OCR, Copy, Save, Cancel.
    let ocr_btn = gtk4::Button::with_label("OCR");
    ocr_btn.add_css_class("nyx-capture-action");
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

    let copy_btn = gtk4::Button::with_label(if is_zh { "复制" } else { "Copy" });
    copy_btn.add_css_class("nyx-capture-action");
    copy_btn.add_css_class("primary");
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
    save_btn.add_css_class("nyx-capture-action");
    save_btn.add_css_class("success");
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
    cancel_btn.add_css_class("nyx-capture-action");
    cancel_btn.add_css_class("danger");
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
                        toolbar_c.set_visible(true);
                        canvas_c.queue_draw();
                        return;
                    }

                    // Non-annotated fast path: execute immediate OCR / Save / Copy and exit!
                    let immediate_res = st.render_final_png().and_then(|(png_bytes, pw, ph)| {
                        let mut saved_path: Option<PathBuf> = None;
                        let mut copied_image = false;
                        let mut ocr_text = None;
                        let mut ocr_language = None;
                        let mut copied_ocr_text = false;

                        if st.ocr_on_select {
                            let ocr =
                                run_ocr_on_png_bytes(&png_bytes, st.ocr_lang.as_deref(), true)?;
                            copied_ocr_text = ocr.copied_to_clipboard;
                            ocr_language = Some(ocr.language_used);
                            ocr_text = Some(ocr.text);
                        }
                        if let Some(target_path) = resolve_save_path(&st.save_target) {
                            saved_path = Some(write_bytes_atomic(&target_path, &png_bytes)?);
                        }
                        if st.copy_on_finish {
                            copy_png_to_clipboard(&png_bytes)?;
                            copied_image = true;
                        }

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
                            saved_path,
                            copied_image,
                            ocr_text,
                            ocr_language,
                            copied_ocr_text,
                            annotations_count: 0,
                            cancelled: false,
                        })
                    });

                    st.outcome = Some(immediate_res);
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
                for (k, b) in btns_c.borrow().iter() {
                    if *k == tool {
                        b.add_css_class("active");
                    } else {
                        b.remove_css_class("active");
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

    win.set_child(Some(&root_overlay));
    win.present();
    canvas.grab_focus();
    main_loop.run();

    state
        .borrow_mut()
        .outcome
        .take()
        .unwrap_or(Err(CaptureError::Cancelled))
}

fn append_toolbar_sep(toolbar: &gtk4::Box) {
    let sep = gtk4::Separator::new(gtk4::Orientation::Vertical);
    sep.add_css_class("nyx-capture-sep");
    toolbar.append(&sep);
}

// ============================================================================
// High-DPI Cairo Overlay Frame Renderer (Scrim, Snap Lasers, HUD, 8x Loupe)
// ============================================================================

fn draw_overlay_frame(
    cr: &Context,
    st: &CaptureSessionState,
    capture_theme: &CaptureTheme,
    widget_w: f64,
    widget_h: f64,
) -> Result<(), CaptureError> {
    let accent = Rgba::from_design_rgb(capture_theme.theme.roles.accent);
    let surface_bg = Rgba::from_design_rgb(capture_theme.theme.roles.surface_card);
    let ink = Rgba::from_design_rgb(capture_theme.theme.roles.ink);

    if st.is_standalone_edit {
        // Editor backdrop using active selandia-design sunken surface color.
        let bg = capture_theme.theme.roles.surface_sunken;
        cr.set_source_rgb(
            f64::from(bg.r) / 255.0,
            f64::from(bg.g) / 255.0,
            f64::from(bg.b) / 255.0,
        );
        cr.paint()?;
        draw_annotating_canvas(cr, st, accent, widget_w, widget_h)?;
        return Ok(());
    }

    // Frozen full-screen screenshot layer scaled cleanly to logical overlay bounds.
    if let (Some(frame), Some(surf)) = (&st.full_frame, &st.full_surface) {
        cr.save()?;
        let sx = widget_w / f64::from(frame.width.max(1));
        let sy = widget_h / f64::from(frame.height.max(1));
        cr.scale(sx, sy);
        cr.set_source_surface(surf, 0.0, 0.0)?;
        cr.paint()?;
        cr.restore()?;
    }

    match st.phase {
        OverlayPhase::Selecting => {
            let active_rect = compute_live_selection_rect(st);

            // Dim scrim outside the active selection / hovered snapped window.
            cr.save()?;
            cr.rectangle(0.0, 0.0, widget_w, widget_h);
            if let Some(sel) = active_rect {
                cr.rectangle(sel.x + sel.width, sel.y, -sel.width, sel.height);
            }
            cr.set_fill_rule(cairo::FillRule::EvenOdd);
            cr.set_source_rgba(0.03, 0.05, 0.08, 0.46);
            cr.fill()?;
            cr.restore()?;

            // Magnetic alignment laser guides during drag.
            if !st.active_guides.vertical_x.is_empty() || !st.active_guides.horizontal_y.is_empty() {
                let (ar, ag, ab, _) = accent.to_cairo();
                cr.save()?;
                cr.set_source_rgba(ar, ag, ab, 0.78);
                cr.set_line_width(1.2);
                cr.set_dash(&[6.0, 4.0], 0.0);
                for &vx in &st.active_guides.vertical_x {
                    cr.move_to(vx, 0.0);
                    cr.line_to(vx, widget_h);
                }
                for &hy in &st.active_guides.horizontal_y {
                    cr.move_to(0.0, hy);
                    cr.line_to(widget_w, hy);
                }
                cr.stroke()?;
                cr.restore()?;
            }

            // Highlighted selection / snapped window border + live pixel-size HUD pill.
            if let Some(sel) = active_rect {
                let (ar, ag, ab, _) = accent.to_cairo();
                cr.save()?;
                cr.rectangle(sel.x, sel.y, sel.width, sel.height);
                cr.set_source_rgba(ar, ag, ab, 0.96);
                cr.set_line_width(2.0);
                cr.stroke()?;

                // Corner ticks for architectural precision.
                draw_corner_handles(cr, sel, accent)?;
                cr.restore()?;

                let scale = st.full_frame.as_ref().map_or(1.0, |f| f.scale);
                let phys_w = (sel.width * scale).round() as u32;
                let phys_h = (sel.height * scale).round() as u32;
                let hud_text = if matches!(st.draft, DraftGesture::None)
                    && let Some(ref target) = st.hovered_target
                {
                    let title_short: String = target.label.chars().take(28).collect();
                    format!("{} · {}×{} px", title_short, phys_w, phys_h)
                } else {
                    format!(
                        "{}×{} ({}×{} px)",
                        sel.width.round() as u32,
                        sel.height.round() as u32,
                        phys_w,
                        phys_h
                    )
                };
                draw_hud_pill(
                    cr,
                    sel.x.clamp(12.0, (widget_w - 280.0).max(12.0)),
                    if sel.y > 38.0 {
                        sel.y - 34.0
                    } else {
                        (sel.y + 10.0).min(widget_h - 40.0)
                    },
                    &hud_text,
                    surface_bg,
                    ink,
                    accent,
                )?;
            }

            // Top-center concise shortcut hint pill.
            let mode_badge = if st.enter_annotate_after_select {
                if capture_theme.is_zh() {
                    "标注模式 · 点击吸附窗口 / 拖拽选区 · A 切换 · Alt 取消吸附 · Esc 取消"
                } else {
                    "Annotate · Click: Snap Window · Drag: Region · A: Toggle · Alt: Free · Esc"
                }
            } else if st.ocr_on_select {
                if capture_theme.is_zh() {
                    "OCR 识别模式 · 点击窗口或拖拽文字区域 · Esc 取消"
                } else {
                    "OCR Mode · Click Window or Drag Text Region · Esc: Cancel"
                }
            } else if capture_theme.is_zh() {
                "点击吸附窗口 / 拖拽选区 · A 标注 · O 文字识别 · Alt 自由选区 · Esc 取消"
            } else {
                "Click: Snap Window · Drag: Region · A: Annotate · O: OCR · Alt: Free · Esc"
            };
            draw_centered_top_pill(cr, widget_w, mode_badge, surface_bg, ink, accent)?;

            // 8x Pixel Magnifier Loupe with crosshair & hex RGB readout.
            if let (Some(cursor), Some(frame)) = (st.cursor, st.full_frame.as_ref()) {
                draw_magnifier_loupe(
                    cr,
                    frame,
                    cursor,
                    widget_w,
                    widget_h,
                    surface_bg,
                    ink,
                    accent,
                )?;
            }
        }
        OverlayPhase::Annotating => {
            // Dim outside the committed selection region so focus locks cleanly onto the edited cutout.
            let sel = st.selection_local;
            cr.save()?;
            cr.rectangle(0.0, 0.0, widget_w, widget_h);
            cr.rectangle(sel.x + sel.width, sel.y, -sel.width, sel.height);
            cr.set_fill_rule(cairo::FillRule::EvenOdd);
            cr.set_source_rgba(0.02, 0.04, 0.07, 0.62);
            cr.fill()?;
            cr.restore()?;

            draw_annotating_canvas(cr, st, accent, widget_w, widget_h)?;
        }
    }

    Ok(())
}

fn compute_live_selection_rect(st: &CaptureSessionState) -> Option<RectF> {
    let frame = st.full_frame.as_ref()?;
    match &st.draft {
        DraftGesture::Selecting {
            anchor,
            current,
            moved: true,
        } => {
            let gx0 = f64::from(frame.logical_x) + anchor.x;
            let gy0 = f64::from(frame.logical_y) + anchor.y;
            let gx1 = f64::from(frame.logical_x) + current.x;
            let gy1 = f64::from(frame.logical_y) + current.y;
            let snapped = st.snap_solver.snap_drag_rect(
                gx0,
                gy0,
                gx1,
                gy1,
                DEFAULT_SNAP_THRESHOLD_PX,
                !st.alt_held,
            );
            Some(RectF::new(
                snapped.rect.x - f64::from(frame.logical_x),
                snapped.rect.y - f64::from(frame.logical_y),
                snapped.rect.width,
                snapped.rect.height,
            ))
        }
        _ => st.hovered_target.as_ref().map(|t| {
            RectF::new(
                t.rect.x - f64::from(frame.logical_x),
                t.rect.y - f64::from(frame.logical_y),
                t.rect.width,
                t.rect.height,
            )
        }),
    }
}

fn draw_annotating_canvas(
    cr: &Context,
    st: &CaptureSessionState,
    accent: Rgba,
    widget_w: f64,
    widget_h: f64,
) -> Result<(), CaptureError> {
    let canvas = st.current_canvas_rect(widget_w, widget_h);
    let (doc_w, doc_h) = st.logical_doc_size();

    // Paint either redacted base cache or raw cropped surface clipped to canvas rect.
    if let Some(surf) = st
        .cached_redacted_surface
        .as_ref()
        .or(st.crop_base_surface.as_ref())
    {
        cr.save()?;
        cr.rectangle(canvas.x, canvas.y, canvas.width, canvas.height);
        cr.clip();
        cr.translate(canvas.x, canvas.y);
        cr.scale(
            canvas.width / f64::from(surf.width().max(1)),
            canvas.height / f64::from(surf.height().max(1)),
        );
        cr.set_operator(Operator::Source);
        cr.set_source_surface(surf, 0.0, 0.0)?;
        cr.paint()?;
        cr.restore()?;
    }

    // Paint all committed vector shapes + live in-progress draft shape in document space.
    cr.save()?;
    cr.rectangle(canvas.x, canvas.y, canvas.width, canvas.height);
    cr.clip();
    cr.translate(canvas.x, canvas.y);
    cr.scale(canvas.width / doc_w.max(1.0), canvas.height / doc_h.max(1.0));

    for (idx, item) in st.doc.items().iter().enumerate() {
        paint_annotation_shape(cr, &item.shape)?;
        if st.doc.selected_index() == Some(idx) {
            paint_selection_highlight(cr, item, accent)?;
        }
    }

    // Live in-progress draft preview.
    if let DraftGesture::DrawingShape {
        tool,
        start,
        current,
        points,
    } = &st.draft
    {
        match tool {
            ToolKind::Rectangle => {
                let s = AnnotationShape::Rectangle {
                    rect: RectF::from_points(start.x, start.y, current.x, current.y),
                    color: st.color,
                    stroke_width: st.stroke_width,
                    filled: false,
                };
                paint_annotation_shape(cr, &s)?;
            }
            ToolKind::Ellipse => {
                let s = AnnotationShape::Ellipse {
                    rect: RectF::from_points(start.x, start.y, current.x, current.y),
                    color: st.color,
                    stroke_width: st.stroke_width,
                    filled: false,
                };
                paint_annotation_shape(cr, &s)?;
            }
            ToolKind::Arrow => {
                let s = AnnotationShape::Arrow {
                    start: *start,
                    end: *current,
                    color: st.color,
                    stroke_width: st.stroke_width,
                };
                paint_annotation_shape(cr, &s)?;
            }
            ToolKind::Pen => {
                let s = AnnotationShape::Pen {
                    points: points.clone(),
                    color: st.color,
                    stroke_width: st.stroke_width,
                };
                paint_annotation_shape(cr, &s)?;
            }
            ToolKind::Highlighter => {
                let s = AnnotationShape::Highlighter {
                    points: points.clone(),
                    color: st.color,
                    stroke_width: st.stroke_width,
                };
                paint_annotation_shape(cr, &s)?;
            }
            ToolKind::Callout => {
                let tail = (start.dist(*current) >= 18.0).then_some(*current);
                let s = AnnotationShape::Callout {
                    number: st.doc.next_callout_number(),
                    center: *start,
                    tail,
                    radius: (st.stroke_width * 1.4 + 10.0).clamp(13.0, 24.0),
                    color: st.color,
                };
                paint_annotation_shape(cr, &s)?;
            }
            ToolKind::Pixelate | ToolKind::Blur => {
                let r = RectF::from_points(start.x, start.y, current.x, current.y);
                let (ar, ag, ab, _) = accent.to_cairo();
                cr.rectangle(r.x, r.y, r.width, r.height);
                cr.set_source_rgba(ar, ag, ab, 0.9);
                cr.set_line_width(1.5);
                cr.set_dash(&[4.0, 4.0], 0.0);
                cr.stroke()?;
            }
            ToolKind::Select | ToolKind::Text => {}
        }
    }
    cr.restore()?;

    // Crisp frame border around the editable canvas.
    let (ar, ag, ab, _) = accent.to_cairo();
    cr.save()?;
    cr.rectangle(canvas.x, canvas.y, canvas.width, canvas.height);
    cr.set_source_rgba(ar, ag, ab, 0.92);
    cr.set_line_width(2.0);
    cr.stroke()?;
    cr.restore()?;

    Ok(())
}

fn draw_corner_handles(cr: &Context, rect: RectF, accent: Rgba) -> Result<(), CaptureError> {
    let (ar, ag, ab, _) = accent.to_cairo();
    let corners = [
        (rect.x, rect.y),
        (rect.right(), rect.y),
        (rect.x, rect.bottom()),
        (rect.right(), rect.bottom()),
    ];
    for (cx, cy) in corners {
        cr.arc(cx, cy, 4.0, 0.0, 2.0 * PI);
        cr.set_source_rgba(ar, ag, ab, 1.0);
        cr.fill_preserve()?;
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.95);
        cr.set_line_width(1.4);
        cr.stroke()?;
    }
    Ok(())
}

fn draw_hud_pill(
    cr: &Context,
    x: f64,
    y: f64,
    text: &str,
    bg: Rgba,
    fg: Rgba,
    border: Rgba,
) -> Result<(), CaptureError> {
    cr.save()?;
    cr.select_font_face("sans-serif", cairo::FontSlant::Normal, cairo::FontWeight::Bold);
    cr.set_font_size(12.5);
    let ext = cr.text_extents(text)?;
    let pad_x = 10.0;
    let w = ext.width() + pad_x * 2.0;
    let h = 26.0;

    rounded_rect_path(cr, x, y, w, h, 7.0);
    let (br, bg_c, bb, _) = bg.to_cairo();
    cr.set_source_rgba(br, bg_c, bb, 0.92);
    cr.fill_preserve()?;
    let (er, eg, eb, _) = border.to_cairo();
    cr.set_source_rgba(er, eg, eb, 0.85);
    cr.set_line_width(1.2);
    cr.stroke()?;

    let (fr, fg_c, fb, _) = fg.to_cairo();
    cr.set_source_rgba(fr, fg_c, fb, 0.98);
    cr.move_to(x + pad_x, y + 17.5);
    cr.show_text(text)?;
    cr.restore()?;
    Ok(())
}

fn draw_centered_top_pill(
    cr: &Context,
    widget_w: f64,
    text: &str,
    bg: Rgba,
    fg: Rgba,
    border: Rgba,
) -> Result<(), CaptureError> {
    cr.save()?;
    cr.select_font_face("sans-serif", cairo::FontSlant::Normal, cairo::FontWeight::Bold);
    cr.set_font_size(12.0);
    let ext = cr.text_extents(text)?;
    let pill_w = ext.width() + 24.0;
    let x = ((widget_w - pill_w) * 0.5).max(12.0);
    draw_hud_pill(cr, x, 16.0, text, bg, fg, border)?;
    cr.restore()?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn draw_magnifier_loupe(
    cr: &Context,
    frame: &CapturedFrame,
    cursor: Point,
    widget_w: f64,
    widget_h: f64,
    bg: Rgba,
    fg: Rgba,
    accent: Rgba,
) -> Result<(), CaptureError> {
    const GRID_RADIUS: i32 = 8; // 17x17 pixels
    const GRID_CELLS: i32 = GRID_RADIUS * 2 + 1;
    const CELL_PX: f64 = 7.0;
    let grid_size = f64::from(GRID_CELLS) * CELL_PX;
    let footer_h = 26.0;
    let loupe_w = grid_size + 8.0;
    let loupe_h = grid_size + footer_h + 8.0;

    let offset = 22.0;
    let lx = if cursor.x + offset + loupe_w > widget_w - 8.0 {
        (cursor.x - offset - loupe_w).max(8.0)
    } else {
        cursor.x + offset
    };
    let ly = if cursor.y + offset + loupe_h > widget_h - 8.0 {
        (cursor.y - offset - loupe_h).max(8.0)
    } else {
        cursor.y + offset
    };

    let phys_x = ((cursor.x / widget_w.max(1.0)) * f64::from(frame.width))
        .floor()
        .clamp(0.0, f64::from(frame.width.saturating_sub(1))) as i32;
    let phys_y = ((cursor.y / widget_h.max(1.0)) * f64::from(frame.height))
        .floor()
        .clamp(0.0, f64::from(frame.height.saturating_sub(1))) as i32;

    cr.save()?;
    // Card background
    rounded_rect_path(cr, lx, ly, loupe_w, loupe_h, 9.0);
    let (br, bg_c, bb, _) = bg.to_cairo();
    cr.set_source_rgba(br, bg_c, bb, 0.94);
    cr.fill_preserve()?;
    let (ar, ag, ab, _) = accent.to_cairo();
    cr.set_source_rgba(ar, ag, ab, 0.90);
    cr.set_line_width(1.5);
    cr.stroke()?;

    // Magnified pixel grid
    let gx = lx + 4.0;
    let gy = ly + 4.0;
    let fw = frame.width as i32;
    let fh = frame.height as i32;
    let mut center_rgb = (0_u8, 0_u8, 0_u8);

    for dy in -GRID_RADIUS..=GRID_RADIUS {
        let sy = (phys_y + dy).clamp(0, fh - 1) as usize;
        for dx in -GRID_RADIUS..=GRID_RADIUS {
            let sx = (phys_x + dx).clamp(0, fw - 1) as usize;
            let idx = (sy * frame.width as usize + sx) * 4;
            let r = frame.rgba[idx];
            let g = frame.rgba[idx + 1];
            let b = frame.rgba[idx + 2];
            if dx == 0 && dy == 0 {
                center_rgb = (r, g, b);
            }
            cr.set_source_rgb(
                f64::from(r) / 255.0,
                f64::from(g) / 255.0,
                f64::from(b) / 255.0,
            );
            cr.rectangle(
                gx + f64::from(dx + GRID_RADIUS) * CELL_PX,
                gy + f64::from(dy + GRID_RADIUS) * CELL_PX,
                CELL_PX,
                CELL_PX,
            );
            cr.fill()?;
        }
    }

    // Center pixel crosshair highlight
    let cx = gx + f64::from(GRID_RADIUS) * CELL_PX;
    let cy = gy + f64::from(GRID_RADIUS) * CELL_PX;
    cr.rectangle(cx, cy, CELL_PX, CELL_PX);
    cr.set_source_rgba(ar, ag, ab, 1.0);
    cr.set_line_width(1.6);
    cr.stroke()?;

    // Footer with color swatch + exact physical pixel coords & hex color
    let fy = gy + grid_size + 6.0;
    cr.set_source_rgb(
        f64::from(center_rgb.0) / 255.0,
        f64::from(center_rgb.1) / 255.0,
        f64::from(center_rgb.2) / 255.0,
    );
    cr.rectangle(gx + 2.0, fy + 2.0, 12.0, 12.0);
    cr.fill()?;

    let info = format!(
        "{},{} #{:02x}{:02x}{:02x}",
        phys_x, phys_y, center_rgb.0, center_rgb.1, center_rgb.2
    );
    cr.select_font_face("monospace", cairo::FontSlant::Normal, cairo::FontWeight::Bold);
    cr.set_font_size(10.5);
    let (fr, fg_c, fb, _) = fg.to_cairo();
    cr.set_source_rgba(fr, fg_c, fb, 0.96);
    cr.move_to(gx + 18.0, fy + 12.0);
    cr.show_text(&info)?;

    cr.restore()?;
    Ok(())
}
