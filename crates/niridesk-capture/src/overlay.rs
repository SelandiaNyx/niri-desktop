//! Frozen-frame fullscreen GTK4 + `gtk4-layer-shell` interactive capture & annotation overlay
//! (`namespace = "niridesk-capture"`, `Layer::Overlay`, `KeyboardMode::Exclusive`) plus standalone
//! image editor (`niridesk-capture edit <FILE>`).
//!
//! Owns interactive pointer/keyboard gestures, Spatial Glass v2 Cairo/PangoCairo HUD rendering
//! (CJK-safe Pango layouts with `"tnum" 1` tabular readouts, `CornerProfile`-aware resize handles,
//! polarity-aware dimmed scrims, and Liquid Glass specular top rims), floating toolbar controls
//! with native pointer cursors, and strict single-language (`zh_CN` / `en_US`) UI copy.
//! Does NOT own screencopy transport (`niridesk-wayland`), CSS generation (`theme.rs`), or vector
//! redaction kernels (`annotations.rs`).

use std::cell::{Cell, RefCell};
use std::f64::consts::PI;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use cairo::{Context, ImageSurface, LinearGradient, Operator};
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use pango::Weight;
use niridesk_design::{CornerProfile, ResolvedTheme, Rgb, UiLocale, WCAG_AA_NORMAL, tr};
use niridesk_wayland::{CaptureRegion, CapturedFrame};

use crate::annotations::{
    ANNOTATION_SWATCHES, AnnotationDocument, AnnotationShape, Point, RedactionMode, Rgba,
    STROKE_WIDTH_PRESETS, ToolKind, build_redacted_base_surface, create_pango_layout_styled,
    localized_swatch_label, paint_annotation_shape, paint_selection_highlight,
    render_annotated_surface, rounded_rect_path, show_pango_layout,
};
use crate::cli::{CaptureResult, DimensionsJson, GeometryJson, RegionArgs, SaveTarget};
use crate::error::CaptureError;
use crate::niri_snap::{DEFAULT_SNAP_THRESHOLD_PX, RectF, SnapGuides, SnapSolver, SnapTarget};
use crate::output::{
    captured_frame_to_surface, copy_png_to_clipboard, load_image_file_to_surface,
    resolve_save_path, run_ocr_on_png_bytes, surface_to_png_bytes, unique_screenshot_path,
    default_screenshots_dir, write_bytes_atomic,
};
use crate::pin_window::{PinViewState, collect_pin_ui_copy, run_pin_window};
use crate::qr_scan::{
    collect_qr_ui_copy, format_qr_error_toast, format_qr_result_toast, scan_png_bytes_for_qr,
};
use crate::theme::CaptureTheme;

/// Layer-shell surface namespace for Niri blur/layer rules.
pub const LAYER_SHELL_NAMESPACE: &str = "niridesk-capture";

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
    qr_on_select: bool,
    pin_on_finish: bool,
    copy_on_finish: bool,
    save_target: SaveTarget,
    ocr_lang: Option<String>,
    source_name: Option<String>,

    // Optional floating sticker handed off after the fullscreen overlay exits.
    launch_pin_after_close: Option<(ImageSurface, Option<String>)>,

    // Optional deferred non-annotated fast-path capture executed AFTER overlay dismissal so
    // `tesseract` (up to 30s) / `zbarimg` / `wl-copy` NEVER block under `KeyboardMode::Exclusive`.
    deferred_immediate_surface: Option<ImageSurface>,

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

    fn render_final_surface(&self) -> Result<ImageSurface, CaptureError> {
        let base = self
            .crop_base_surface
            .as_ref()
            .ok_or_else(|| CaptureError::Image("no image surface ready for export".into()))?;
        let (doc_w, doc_h) = self.logical_doc_size();
        render_annotated_surface(base, &self.doc, doc_w, doc_h)
    }

    fn render_final_png(&self) -> Result<(Vec<u8>, u32, u32), CaptureError> {
        let rendered = self.render_final_surface()?;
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

/// Launch the frozen-frame fullscreen GTK4 + `gtk4-layer-shell` overlay for `niridesk-capture region`.
pub fn run_region_overlay(
    frame: CapturedFrame,
    snap_solver: SnapSolver,
    args: &RegionArgs,
) -> Result<CaptureResult, CaptureError> {
    crate::pin_window::ensure_capture_prgname();
    gtk4::init().map_err(|_| CaptureError::NoDisplay)?;
    let display = gdk4::Display::default().ok_or(CaptureError::NoDisplay)?;
    let capture_theme = CaptureTheme::load_active();
    install_capture_css(&display, &capture_theme);

    let full_surface = captured_frame_to_surface(&frame)?;
    let accent_rgba = Rgba::from_design_rgb(capture_theme.theme.roles.accent);

    let win = gtk4::Window::new();
    win.set_decorated(false);
    win.add_css_class("nd-capture-window");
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

    let source_name = frame.output_name.clone();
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
        qr_on_select: args.qr,
        pin_on_finish: args.pin,
        copy_on_finish: args.copy,
        save_target: args.save.clone(),
        ocr_lang: args.ocr_lang.clone(),
        source_name,
        launch_pin_after_close: None,
        deferred_immediate_surface: None,
        outcome: None,
    }));

    run_overlay_ui(win, state, capture_theme)
}

/// Launch the standalone GTK4 vector annotation & privacy-redaction editor for `niridesk-capture edit <FILE>`.
pub fn run_edit_window(
    file_path: &Path,
    output_path: Option<&Path>,
    copy_on_save: bool,
) -> Result<CaptureResult, CaptureError> {
    let base_surface = load_image_file_to_surface(file_path)?;
    crate::pin_window::ensure_capture_prgname();
    gtk4::init().map_err(|_| CaptureError::NoDisplay)?;
    let display = gdk4::Display::default().ok_or(CaptureError::NoDisplay)?;
    let capture_theme = CaptureTheme::load_active();
    install_capture_css(&display, &capture_theme);

    let img_w = base_surface.width().max(1);
    let img_h = base_surface.height().max(1);
    let accent_rgba = Rgba::from_design_rgb(capture_theme.theme.roles.accent);

    let win = gtk4::Window::new();
    let title = edit_window_title(
        capture_theme.locale,
        file_path.file_name().and_then(|n| n.to_str()),
    );
    win.set_title(Some(&title));
    win.set_default_size((img_w + 80).clamp(920, 1800), (img_h + 140).clamp(620, 1100));

    let save_target = match output_path {
        Some(p) => SaveTarget::Path(p.to_path_buf()),
        None => SaveTarget::DefaultDir,
    };

    let source_name = file_path
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::to_string);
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
        qr_on_select: false,
        pin_on_finish: false,
        copy_on_finish: copy_on_save,
        save_target,
        ocr_lang: None,
        source_name,
        launch_pin_after_close: None,
        deferred_immediate_surface: None,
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
// Strict Single-Language UI Copy Helpers (`ZhCn` / `EnUs`)
// ============================================================================

fn edit_window_title(locale: UiLocale, file_name: Option<&str>) -> String {
    match (locale, file_name.filter(|s| !s.trim().is_empty())) {
        (UiLocale::ZhCn, Some(name)) => format!("NiriDesk 截图编辑 — {name}"),
        (UiLocale::ZhCn, None) => "NiriDesk 截图编辑".to_string(),
        (UiLocale::EnUs, Some(name)) => format!("NiriDesk Capture — {name}"),
        (UiLocale::EnUs, None) => "NiriDesk Capture — Edit".to_string(),
    }
}

fn tool_button_tooltip(tool: ToolKind, locale: UiLocale) -> String {
    match locale {
        UiLocale::ZhCn => match tool {
            ToolKind::Select => "选择与移动标注",
            ToolKind::Rectangle => "矩形框选标注",
            ToolKind::Ellipse => "椭圆标注",
            ToolKind::Arrow => "箭头标注",
            ToolKind::Pen => "自由画笔",
            ToolKind::Highlighter => "荧光笔高亮",
            ToolKind::Pixelate => "马赛克隐私打码",
            ToolKind::Blur => "模糊隐私打码",
            ToolKind::Callout => "编号气泡标注",
            ToolKind::Text => "文字标注",
        }
        .to_string(),
        UiLocale::EnUs => format!("{} ({})", tool.label(false), tool.shortcut_key()),
    }
}

fn format_ocr_language_label(lang_spec: &str, locale: UiLocale) -> String {
    match (locale, lang_spec.trim()) {
        (UiLocale::ZhCn, "chi_sim+eng") => "中英双语".to_string(),
        (UiLocale::ZhCn, "chi_sim") => "简体中文".to_string(),
        (UiLocale::ZhCn, "chi_tra") => "繁体中文".to_string(),
        (UiLocale::ZhCn, "eng") => "英文".to_string(),
        (UiLocale::ZhCn, "jpn") => "日文".to_string(),
        (UiLocale::ZhCn, _) => "自动语言".to_string(),
        (UiLocale::EnUs, "chi_sim+eng") => "Chinese + English".to_string(),
        (UiLocale::EnUs, "chi_sim") => "Simplified Chinese".to_string(),
        (UiLocale::EnUs, "chi_tra") => "Traditional Chinese".to_string(),
        (UiLocale::EnUs, "eng") => "English".to_string(),
        (UiLocale::EnUs, "jpn") => "Japanese".to_string(),
        (UiLocale::EnUs, other) if !other.is_empty() => other.to_string(),
        (UiLocale::EnUs, _) => "Auto".to_string(),
    }
}

fn format_ocr_result_toast(
    locale: UiLocale,
    char_count: usize,
    lang_spec: &str,
    copied_to_clipboard: bool,
) -> String {
    let lang = format_ocr_language_label(lang_spec, locale);
    match locale {
        UiLocale::ZhCn => {
            if char_count == 0 {
                format!("未识别到文字（{lang}）")
            } else if copied_to_clipboard {
                format!("OCR 已复制 {char_count} 字（{lang}）")
            } else {
                format!("OCR 已识别 {char_count} 字，剪贴板不可用")
            }
        }
        UiLocale::EnUs => {
            if char_count == 0 {
                format!("No text recognized ({lang})")
            } else if copied_to_clipboard {
                format!("OCR copied {char_count} chars ({lang})")
            } else {
                format!("OCR recognized {char_count} chars (clipboard unavailable)")
            }
        }
    }
}

fn format_ocr_render_error_toast(locale: UiLocale) -> &'static str {
    match locale {
        UiLocale::ZhCn => "OCR 图像渲染失败，请重试",
        UiLocale::EnUs => "OCR image render failed",
    }
}

fn format_ocr_error_toast(locale: UiLocale, err: &CaptureError) -> String {
    match locale {
        UiLocale::ZhCn => match err {
            CaptureError::MissingTool(tool) => match tool.as_str() {
                "tesseract" | "wl-copy" => format!("未检测到 {tool}，请先安装后重试"),
                _ => "缺少必需系统工具，请安装后重试".to_string(),
            },
            CaptureError::CommandFailed(_) => "OCR 识别进程执行失败，请检查语言包".to_string(),
            CaptureError::Io(_) => "OCR 读写异常，请稍后重试".to_string(),
            CaptureError::Image(_)
            | CaptureError::Cairo(_)
            | CaptureError::CairoBorrow(_)
            | CaptureError::CairoIo(_) => "OCR 图像渲染失败，请重试".to_string(),
            _ => "OCR 文字识别失败，请重试".to_string(),
        },
        UiLocale::EnUs => match err {
            CaptureError::MissingTool(tool) => format!("Missing required tool: {tool}"),
            CaptureError::CommandFailed(_) => {
                "OCR recognition failed; check Tesseract language packs".to_string()
            }
            CaptureError::Io(_) => "OCR I/O error; please retry".to_string(),
            CaptureError::Image(_)
            | CaptureError::Cairo(_)
            | CaptureError::CairoBorrow(_)
            | CaptureError::CairoIo(_) => "OCR image render failed".to_string(),
            _ => format!("OCR error: {err}"),
        },
    }
}

fn selecting_mode_badge(locale: UiLocale, annotate: bool, ocr: bool) -> &'static str {
    if annotate {
        match locale {
            UiLocale::ZhCn => {
                "标注模式 · 点击吸附窗口或拖拽选区 · Ctrl+A 切换 · Alt 自由选区 · Esc 取消"
            }
            UiLocale::EnUs => {
                "Annotate · Click: Snap Window · Drag: Region · A: Toggle · Alt: Free · Esc"
            }
        }
    } else if ocr {
        match locale {
            UiLocale::ZhCn => "OCR 识别模式 · 点击窗口或拖拽文字区域 · Esc 取消",
            UiLocale::EnUs => "OCR Mode · Click Window or Drag Text Region · Esc: Cancel",
        }
    } else {
        match locale {
            UiLocale::ZhCn => {
                "点击吸附窗口或拖拽选区 · Ctrl+A 标注 · Ctrl+O 识别文字 · Alt 自由选区 · Esc 取消"
            }
            UiLocale::EnUs => {
                "Click: Snap Window · Drag: Region · A: Annotate · O: OCR · Alt: Free · Esc"
            }
        }
    }
}

fn format_selection_hud_text(
    hovered_label: Option<&str>,
    logical_w: u32,
    logical_h: u32,
    phys_w: u32,
    phys_h: u32,
) -> String {
    if let Some(label) = hovered_label {
        let title_short: String = label.chars().take(28).collect();
        format!("{title_short} · {phys_w}×{phys_h}px")
    } else {
        format!("{logical_w}×{logical_h} ({phys_w}×{phys_h}px)")
    }
}

/// Enumerate every user-facing UI string emitted by `niridesk-capture`'s overlay and toolbar so
/// automated tests can verify strict single-language purity in both `ZhCn` and `EnUs`.
pub fn collect_capture_ui_copy(locale: UiLocale) -> Vec<String> {
    let is_zh = matches!(locale, UiLocale::ZhCn);
    let mut strings = vec![
        edit_window_title(locale, None),
        if is_zh {
            "输入标注文字，Enter 确认"
        } else {
            "Type annotation, press Enter"
        }
        .to_string(),
        if is_zh { "主题强调色" } else { "Theme Accent" }.to_string(),
        if is_zh { "切换线条粗细" } else { "Cycle stroke width" }.to_string(),
        if is_zh { "撤销 (Ctrl+Z)" } else { "Undo (Ctrl+Z)" }.to_string(),
        if is_zh { "重做 (Ctrl+Y)" } else { "Redo (Ctrl+Y)" }.to_string(),
        "OCR".to_string(),
        if is_zh {
            "离线文字识别并复制到剪贴板 (Ctrl+O)"
        } else {
            "Offline OCR to clipboard (Ctrl+O)"
        }
        .to_string(),
        tr(locale, "扫码", "QR").to_string(),
        tr(
            locale,
            "离线扫描二维码或条码并复制 (Ctrl+Q)",
            "Offline QR/barcode scan & copy (Ctrl+Q)",
        )
        .to_string(),
        tr(locale, "贴图", "Pin").to_string(),
        tr(
            locale,
            "将选区固定为桌面悬浮贴图 (Ctrl+P)",
            "Pin selection as floating sticker (Ctrl+P)",
        )
        .to_string(),
        if is_zh { "复制" } else { "Copy" }.to_string(),
        if is_zh {
            "复制 PNG 到剪贴板 (Ctrl+C / Enter)"
        } else {
            "Copy PNG to clipboard (Ctrl+C / Enter)"
        }
        .to_string(),
        if is_zh { "保存" } else { "Save" }.to_string(),
        if is_zh {
            "原子保存 PNG (Ctrl+S)"
        } else {
            "Save PNG atomically (Ctrl+S)"
        }
        .to_string(),
        if is_zh { "取消 (Esc)" } else { "Cancel (Esc)" }.to_string(),
        if is_zh { "已开启标注模式" } else { "Annotate mode ON" }.to_string(),
        if is_zh { "已切换即时截图" } else { "Instant capture mode" }.to_string(),
        if is_zh { "已开启 OCR 文字识别" } else { "OCR mode ON" }.to_string(),
        if is_zh { "已关闭 OCR 模式" } else { "OCR mode OFF" }.to_string(),
        selecting_mode_badge(locale, false, false).to_string(),
        selecting_mode_badge(locale, true, false).to_string(),
        selecting_mode_badge(locale, false, true).to_string(),
        format_selection_hud_text(None, 1280, 720, 1600, 900),
        format_ocr_render_error_toast(locale).to_string(),
        format_ocr_result_toast(locale, 0, "chi_sim+eng", false),
        format_ocr_result_toast(locale, 42, "chi_sim+eng", true),
        format_ocr_result_toast(locale, 42, "eng", false),
        format_ocr_error_toast(locale, &CaptureError::MissingTool("tesseract".into())),
        format_ocr_error_toast(locale, &CaptureError::MissingTool("wl-copy".into())),
        format_ocr_error_toast(locale, &CaptureError::CommandFailed("exit 1".into())),
        format_ocr_error_toast(locale, &CaptureError::Image("decode".into())),
    ];

    for tool in ToolKind::ALL {
        strings.push(tool.label(is_zh).to_string());
        strings.push(tool_button_tooltip(tool, locale));
    }
    for (idx, (en_name, _)) in ANNOTATION_SWATCHES.iter().enumerate() {
        strings.push(localized_swatch_label(idx, en_name, is_zh));
    }
    strings.extend(collect_pin_ui_copy(locale));
    strings.extend(collect_qr_ui_copy(locale));

    strings
}

// ============================================================================
// Unified GTK4 Overlay Canvas, Toolbar, Swatches, Input Controllers & Actions
// ============================================================================

fn run_overlay_ui(
    win: gtk4::Window,
    state: Rc<RefCell<CaptureSessionState>>,
    capture_theme: CaptureTheme,
) -> Result<CaptureResult, CaptureError> {
    let locale = capture_theme.locale;
    let is_zh = capture_theme.is_zh();
    let main_loop = glib::MainLoop::new(None, false);

    let root_overlay = gtk4::Overlay::new();
    let canvas = gtk4::DrawingArea::new();
    canvas.set_hexpand(true);
    canvas.set_vexpand(true);
    canvas.set_can_focus(true);
    if state.borrow().phase == OverlayPhase::Selecting {
        canvas.set_cursor_from_name(Some("crosshair"));
    }
    root_overlay.set_child(Some(&canvas));

    // Toast notification pill (top-center).
    let toast_label = gtk4::Label::new(None);
    toast_label.add_css_class("nd-capture-toast");
    toast_label.set_halign(gtk4::Align::Center);
    toast_label.set_valign(gtk4::Align::Start);
    toast_label.set_margin_top(20);
    toast_label.set_visible(false);
    root_overlay.add_overlay(&toast_label);

    let toast_gen = Rc::new(Cell::new(0_u64));
    let show_toast_sticky = {
        let toast = toast_label.clone();
        let seq = Rc::clone(&toast_gen);
        Rc::new(move |msg: &str| {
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
        Rc::new(move |msg: &str| {
            let ticket = seq.get().wrapping_add(1);
            seq.set(ticket);
            toast.set_text(msg);
            toast.set_visible(true);
            let toast_hide = toast.clone();
            let seq_hide = Rc::clone(&seq);
            glib::timeout_add_local_once(Duration::from_millis(2400), move || {
                if seq_hide.get() == ticket {
                    toast_hide.set_visible(false);
                }
            });
        })
    };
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
        let pin_c = Rc::clone(&finish_pin);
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

    let (mut outcome, mut pending_pin, deferred_surf, deferred_opts) = {
        let mut st = state.borrow_mut();
        (
            st.outcome.take(),
            st.launch_pin_after_close.take(),
            st.deferred_immediate_surface.take(),
            (
                st.ocr_on_select,
                st.ocr_lang.clone(),
                st.qr_on_select,
                st.save_target.clone(),
                st.copy_on_finish,
                st.pin_on_finish,
                st.source_name.clone(),
                st.mode_name.clone(),
                st.selection_global,
            ),
        )
    };
    drop(win);

    // Run deferred fast-path OCR / QR / Save / Copy strictly AFTER the fullscreen exclusive
    // overlay window has been torn down so desktop input is never frozen during `tesseract`!
    if outcome.is_none()
        && let Some(surf) = deferred_surf
    {
        let (
            ocr_on_select,
            ocr_lang,
            qr_on_select,
            save_target,
            copy_on_finish,
            pin_on_finish,
            source_name,
            mode_name,
            selection_global,
        ) = deferred_opts;
        let res = (|| -> Result<CaptureResult, CaptureError> {
            let pw = surf.width().max(0) as u32;
            let ph = surf.height().max(0) as u32;
            let png_bytes = surface_to_png_bytes(&surf)?;
            let mut saved_path: Option<PathBuf> = None;
            let mut copied_image = false;
            let mut ocr_text = None;
            let mut ocr_language = None;
            let mut copied_ocr_text = false;
            let mut qr_text = None;
            let mut qr_kind = None;
            let mut qr_summary = None;
            let mut copied_qr_text = false;

            if ocr_on_select {
                let ocr = run_ocr_on_png_bytes(&png_bytes, ocr_lang.as_deref(), true)?;
                copied_ocr_text = ocr.copied_to_clipboard;
                ocr_language = Some(ocr.language_used);
                ocr_text = Some(ocr.text);
            }
            if qr_on_select {
                let qr = scan_png_bytes_for_qr(&png_bytes, true)?;
                if let Some(primary) = qr.primary() {
                    qr_text = Some(primary.preferred_copy_text().to_string());
                    qr_kind = Some(primary.kind_slug().to_string());
                    qr_summary = Some(primary.summary(locale));
                    copied_qr_text = qr.copied_to_clipboard;
                }
            }
            if let Some(target_path) = resolve_save_path(&save_target) {
                saved_path = Some(write_bytes_atomic(&target_path, &png_bytes)?);
            }
            if copy_on_finish {
                copy_png_to_clipboard(&png_bytes)?;
                copied_image = true;
            }
            let pinned = if pin_on_finish {
                pending_pin = Some((surf, source_name));
                true
            } else {
                false
            };

            Ok(CaptureResult {
                mode: mode_name,
                geometry: selection_global.map(|g| GeometryJson {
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
                qr_text,
                qr_kind,
                qr_summary,
                copied_qr_text,
                pinned,
                annotations_count: 0,
                cancelled: false,
            })
        })();
        outcome = Some(res);
    }

    let outcome = outcome.unwrap_or(Err(CaptureError::Cancelled));

    // Launch floating Pin sticker only after the fullscreen overlay has closed and released
    // its exclusive keyboard grab so Niri / Wayland input routing stays completely clean.
    match (outcome, pending_pin) {
        (Ok(mut result), Some((surf, src_name))) => {
            let pin_res = run_pin_window(surf, src_name.as_deref(), PinViewState::default())?;
            result.pinned = true;
            if result.saved_path.is_none() {
                result.saved_path = pin_res.saved_path;
            }
            result.copied_image |= pin_res.copied_image;
            if result.ocr_text.is_none() {
                result.ocr_text = pin_res.ocr_text;
                result.ocr_language = pin_res.ocr_language;
            }
            result.copied_ocr_text |= pin_res.copied_ocr_text;
            if result.qr_text.is_none() {
                result.qr_text = pin_res.qr_text;
                result.qr_kind = pin_res.qr_kind;
                result.qr_summary = pin_res.qr_summary;
            }
            result.copied_qr_text |= pin_res.copied_qr_text;
            Ok(result)
        }
        (other, _) => other,
    }
}

fn append_toolbar_sep(toolbar: &gtk4::Box) {
    let sep = gtk4::Separator::new(gtk4::Orientation::Vertical);
    sep.add_css_class("nd-capture-sep");
    toolbar.append(&sep);
}

// ============================================================================
// High-DPI Cairo + PangoCairo Overlay Frame Renderer (Spatial Glass v2 HUD)
// ============================================================================

/// Compute polarity-aware dimmed backdrop scrim `(r, g, b, a)` outside the active selection.
///
/// Why polarity-aware: a pitch-black veil clashes harshly over Light-mode surfaces and crushes
/// tonal hierarchy, while a cool architectural frost scrim derived from `surface_sunken` mixed
/// softly with `ink` preserves crisp cutout separation in Light mode without darkening the desktop.
fn backdrop_scrim_rgba(theme: &ResolvedTheme, annotating: bool) -> (f64, f64, f64, f64) {
    let r = &theme.roles;
    if theme.mode.is_dark() {
        let veil = r.surface_sunken.mix(Rgb::BLACK, 0.45);
        let alpha = if annotating { 0.62 } else { 0.48 };
        (
            f64::from(veil.r) / 255.0,
            f64::from(veil.g) / 255.0,
            f64::from(veil.b) / 255.0,
            alpha,
        )
    } else {
        let frost = r.surface_sunken.mix(r.ink, 0.22);
        let alpha = if annotating { 0.46 } else { 0.34 };
        (
            f64::from(frost.r) / 255.0,
            f64::from(frost.g) / 255.0,
            f64::from(frost.b) / 255.0,
            alpha,
        )
    }
}

fn capture_ui_font_stack(capture_theme: &CaptureTheme) -> String {
    let t = &capture_theme.theme;
    match capture_theme.locale {
        UiLocale::ZhCn => format!("{}, {}, sans-serif", t.cjk_fallback_family, t.ui_sans_family),
        UiLocale::EnUs => format!("{}, {}, sans-serif", t.ui_sans_family, t.cjk_fallback_family),
    }
}

fn capture_mono_font_stack(capture_theme: &CaptureTheme) -> String {
    let t = &capture_theme.theme;
    format!("{}, {}, monospace", t.mono_family, t.cjk_fallback_family)
}

fn hud_glass_fill_alpha(theme: &ResolvedTheme) -> f64 {
    let base = f64::from(theme.elevation.osd_opacity).clamp(0.65, 1.0);
    let blur_lift = if theme.elevation.niri_blur_enabled {
        0.0
    } else {
        0.06
    };
    let polarity_lift = if theme.mode.is_dark() { 0.0 } else { 0.04 };
    (base + blur_lift + polarity_lift).clamp(0.76, 0.96)
}

fn hud_pill_radius(theme: &ResolvedTheme, box_h: f64) -> f64 {
    f64::from(theme.geometry.pill_radius_px).min(box_h * 0.5)
}

/// Draw a Liquid Glass 1px inset top specular highlight arc inside a rounded surface
/// (`alpha 0.14` in Dark mode, `0.55` in Light mode), matching `niridesk-lock` / `niridesk-greeter`.
fn draw_liquid_glass_specular_rim(
    cr: &Context,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    radius: f64,
    dark: bool,
) -> Result<(), CaptureError> {
    cr.save()?;
    rounded_rect_path(cr, x, y, w, h, radius);
    cr.clip();
    let grad = LinearGradient::new(0.0, y, 0.0, y + h);
    grad.add_color_stop_rgba(0.0, 1.0, 1.0, 1.0, if dark { 0.14 } else { 0.55 });
    grad.add_color_stop_rgba(0.36, 1.0, 1.0, 1.0, if dark { 0.02 } else { 0.12 });
    grad.add_color_stop_rgba(1.0, 1.0, 1.0, 1.0, 0.0);
    rounded_rect_path(cr, x + 0.5, y + 0.5, (w - 1.0).max(1.0), (h - 1.0).max(1.0), (radius - 0.5).max(0.0));
    cr.set_line_width(1.0);
    cr.set_source(&grad)?;
    cr.stroke()?;
    cr.restore()?;
    Ok(())
}

fn draw_overlay_frame(
    cr: &Context,
    st: &CaptureSessionState,
    capture_theme: &CaptureTheme,
    widget_w: f64,
    widget_h: f64,
) -> Result<(), CaptureError> {
    let theme = &capture_theme.theme;
    let accent = Rgba::from_design_rgb(theme.roles.accent);

    if st.is_standalone_edit {
        // Editor backdrop using active niridesk-design sunken surface color.
        let bg = theme.roles.surface_sunken;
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

            // Polarity-aware dim scrim outside the active selection / hovered snapped window.
            let (sr, sg, sb, sa) = backdrop_scrim_rgba(theme, false);
            cr.save()?;
            cr.rectangle(0.0, 0.0, widget_w, widget_h);
            if let Some(sel) = active_rect {
                cr.rectangle(sel.x + sel.width, sel.y, -sel.width, sel.height);
            }
            cr.set_fill_rule(cairo::FillRule::EvenOdd);
            cr.set_source_rgba(sr, sg, sb, sa);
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

            // Highlighted selection / snapped window border + CornerProfile resize handles + HUD pill.
            if let Some(sel) = active_rect {
                let (ar, ag, ab, _) = accent.to_cairo();
                cr.save()?;
                cr.rectangle(sel.x, sel.y, sel.width, sel.height);
                cr.set_source_rgba(ar, ag, ab, 0.96);
                cr.set_line_width(2.0);
                cr.stroke()?;

                draw_corner_handles(cr, sel, accent, theme.corner_profile, theme.mode.is_dark())?;
                cr.restore()?;

                let scale = st.full_frame.as_ref().map_or(1.0, |f| f.scale);
                let phys_w = (sel.width * scale).round() as u32;
                let phys_h = (sel.height * scale).round() as u32;
                let hovered_label = if matches!(st.draft, DraftGesture::None) {
                    st.hovered_target.as_ref().map(|t| t.label.as_str())
                } else {
                    None
                };
                let hud_text = format_selection_hud_text(
                    hovered_label,
                    sel.width.round() as u32,
                    sel.height.round() as u32,
                    phys_w,
                    phys_h,
                );
                let hud_y = if sel.y > 40.0 {
                    sel.y - 36.0
                } else {
                    (sel.y + 10.0).min((widget_h - 42.0).max(12.0))
                };
                draw_hud_pill(cr, sel.x, hud_y, widget_w, &hud_text, capture_theme)?;
            }

            // Top-center concise shortcut hint pill shaped via PangoCairo (zero CJK tofu).
            let mode_badge = selecting_mode_badge(
                capture_theme.locale,
                st.enter_annotate_after_select,
                st.ocr_on_select,
            );
            draw_centered_top_pill(cr, widget_w, mode_badge, capture_theme)?;

            // 8x Pixel Magnifier Loupe with crosshair & tabular mono hex RGB readout.
            if let (Some(cursor), Some(frame)) = (st.cursor, st.full_frame.as_ref()) {
                draw_magnifier_loupe(cr, frame, cursor, widget_w, widget_h, capture_theme)?;
            }
        }
        OverlayPhase::Annotating => {
            // Polarity-aware dim outside the committed selection region so focus locks cleanly onto the cutout.
            let sel = st.selection_local;
            let (sr, sg, sb, sa) = backdrop_scrim_rgba(theme, true);
            cr.save()?;
            cr.rectangle(0.0, 0.0, widget_w, widget_h);
            cr.rectangle(sel.x + sel.width, sel.y, -sel.width, sel.height);
            cr.set_fill_rule(cairo::FillRule::EvenOdd);
            cr.set_source_rgba(sr, sg, sb, sa);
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

/// Render selection resize handles honoring the active [`CornerProfile`]:
/// - `SoftTactile`: smooth circular tactile handles with contrasting halo ring.
/// - `ArchitecturalCrisp`: crisp architectural corner L-brackets + sharp `6x6` square anchors.
/// - `TechnicalChamfer`: precision CAD right-angle brackets + compact `5x5` square vertices.
fn draw_corner_handles(
    cr: &Context,
    rect: RectF,
    accent: Rgba,
    corner_profile: CornerProfile,
    is_dark: bool,
) -> Result<(), CaptureError> {
    let (ar, ag, ab, _) = accent.to_cairo();
    let (hr, hg, hb, ha) = if is_dark {
        (1.0, 1.0, 1.0, 0.94)
    } else {
        (0.08, 0.11, 0.15, 0.82)
    };
    let corners = [
        (rect.x, rect.y, 1.0_f64, 1.0_f64),
        (rect.right(), rect.y, -1.0_f64, 1.0_f64),
        (rect.x, rect.bottom(), 1.0_f64, -1.0_f64),
        (rect.right(), rect.bottom(), -1.0_f64, -1.0_f64),
    ];

    match corner_profile {
        CornerProfile::SoftTactile => {
            for (cx, cy, _, _) in corners {
                cr.arc(cx, cy, 4.5, 0.0, 2.0 * PI);
                cr.set_source_rgba(ar, ag, ab, 1.0);
                cr.fill_preserve()?;
                cr.set_source_rgba(hr, hg, hb, ha);
                cr.set_line_width(1.5);
                cr.stroke()?;
            }
        }
        CornerProfile::ArchitecturalCrisp => {
            let arm = 10.0_f64.min((rect.width * 0.25).min(rect.height * 0.25)).max(4.0);
            let sq = 6.0;
            let half = sq * 0.5;
            cr.set_line_cap(cairo::LineCap::Square);
            cr.set_line_join(cairo::LineJoin::Miter);
            for (cx, cy, dx, dy) in corners {
                // Crisp outer L-bracket extending along both edges of the selection corner.
                cr.move_to(cx, cy + dy * arm);
                cr.line_to(cx, cy);
                cr.line_to(cx + dx * arm, cy);
                cr.set_source_rgba(hr, hg, hb, ha);
                cr.set_line_width(3.2);
                cr.stroke_preserve()?;
                cr.set_source_rgba(ar, ag, ab, 1.0);
                cr.set_line_width(1.8);
                cr.stroke()?;

                // Sharp square precision anchor vertex.
                cr.rectangle(cx - half, cy - half, sq, sq);
                cr.set_source_rgba(ar, ag, ab, 1.0);
                cr.fill_preserve()?;
                cr.set_source_rgba(hr, hg, hb, ha);
                cr.set_line_width(1.2);
                cr.stroke()?;
            }
        }
        CornerProfile::TechnicalChamfer => {
            let arm = 12.0_f64.min((rect.width * 0.28).min(rect.height * 0.28)).max(5.0);
            let sq = 5.0;
            let half = sq * 0.5;
            cr.set_line_cap(cairo::LineCap::Butt);
            cr.set_line_join(cairo::LineJoin::Bevel);
            for (cx, cy, dx, dy) in corners {
                // Sharp telemetry bracket offset 1px outward for zero-blur CAD alignment.
                let ox = cx - dx * 1.0;
                let oy = cy - dy * 1.0;
                cr.move_to(ox, oy + dy * arm);
                cr.line_to(ox, oy);
                cr.line_to(ox + dx * arm, oy);
                cr.set_source_rgba(hr, hg, hb, ha);
                cr.set_line_width(3.4);
                cr.stroke_preserve()?;
                cr.set_source_rgba(ar, ag, ab, 1.0);
                cr.set_line_width(2.0);
                cr.stroke()?;

                // Compact registration square at the exact selection vertex.
                cr.rectangle(cx - half, cy - half, sq, sq);
                cr.set_source_rgba(ar, ag, ab, 1.0);
                cr.fill_preserve()?;
                cr.set_source_rgba(hr, hg, hb, ha);
                cr.set_line_width(1.0);
                cr.stroke()?;
            }
        }
    }
    Ok(())
}

fn draw_hud_pill(
    cr: &Context,
    preferred_x: f64,
    y: f64,
    widget_w: f64,
    text: &str,
    capture_theme: &CaptureTheme,
) -> Result<(), CaptureError> {
    let theme = &capture_theme.theme;
    let ui_stack = capture_ui_font_stack(capture_theme);
    let font_px = (12.5 * f64::from(theme.font_scale).clamp(0.85, 1.35)).clamp(10.5, 18.0);
    let layout = create_pango_layout_styled(cr, text, &ui_stack, font_px, Weight::Semibold, true);
    let (pw, ph) = layout.pixel_size();
    let pad_x = 11.0;
    let pad_y = 5.0;
    let w = f64::from(pw) + pad_x * 2.0;
    let h = (f64::from(ph) + pad_y * 2.0).max(26.0);
    let x = preferred_x.clamp(12.0, (widget_w - w - 12.0).max(12.0));

    draw_glass_pill_with_layout(cr, x, y, w, h, &layout, pad_x, theme)
}

fn draw_centered_top_pill(
    cr: &Context,
    widget_w: f64,
    text: &str,
    capture_theme: &CaptureTheme,
) -> Result<(), CaptureError> {
    let theme = &capture_theme.theme;
    let ui_stack = capture_ui_font_stack(capture_theme);
    let font_px = (12.0 * f64::from(theme.font_scale).clamp(0.85, 1.35)).clamp(10.0, 17.5);
    let layout = create_pango_layout_styled(cr, text, &ui_stack, font_px, Weight::Semibold, true);
    let (pw, ph) = layout.pixel_size();
    let pad_x = 13.0;
    let pad_y = 5.5;
    let w = f64::from(pw) + pad_x * 2.0;
    let h = (f64::from(ph) + pad_y * 2.0).max(28.0);
    let x = ((widget_w - w) * 0.5).max(12.0);

    draw_glass_pill_with_layout(cr, x, 16.0, w, h, &layout, pad_x, theme)
}

#[allow(clippy::too_many_arguments)]
fn draw_glass_pill_with_layout(
    cr: &Context,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    layout: &pango::Layout,
    pad_x: f64,
    theme: &ResolvedTheme,
) -> Result<(), CaptureError> {
    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let radius = hud_pill_radius(theme, h);
    let fill_alpha = hud_glass_fill_alpha(theme);
    let (_, ph) = layout.pixel_size();

    cr.save()?;
    // Subtle polarity-aware ambient elevation shadow.
    rounded_rect_path(cr, x - 1.0, y + 2.5, w + 2.0, h + 1.5, radius + 1.0);
    cr.set_source_rgba(0.0, 0.0, 0.0, if dark { 0.24 } else { 0.09 });
    cr.fill()?;

    // Spatial Glass translucent body.
    rounded_rect_path(cr, x, y, w, h, radius);
    let bg = Rgba::from_design_rgb(r.surface_card);
    let (br, bg_c, bb, _) = bg.to_cairo();
    cr.set_source_rgba(br, bg_c, bb, fill_alpha);
    cr.fill()?;

    // Liquid Glass inset 1px top specular highlight arc.
    draw_liquid_glass_specular_rim(cr, x, y, w, h, radius, dark)?;

    // Crisp outer hairline accent/border.
    rounded_rect_path(cr, x, y, w, h, radius);
    let border = Rgba::from_design_rgb(r.accent.mix(r.hairline_strong, 0.35));
    let (er, eg, eb, _) = border.to_cairo();
    cr.set_source_rgba(er, eg, eb, if dark { 0.82 } else { 0.72 });
    cr.set_line_width(f64::from(theme.geometry.border_width_px.max(1)));
    cr.stroke()?;

    // Contrast-enforced ink via PangoCairo (zero CJK tofu).
    let pole = if dark { Rgb::WHITE } else { Rgb::BLACK };
    let ink_rgb = r.ink.enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL);
    let (fr, fg_c, fb, _) = Rgba::from_design_rgb(ink_rgb).to_cairo();
    cr.set_source_rgba(fr, fg_c, fb, 0.98);
    cr.move_to(x + pad_x, (y + (h - f64::from(ph)) * 0.5).round());
    show_pango_layout(cr, layout);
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
    capture_theme: &CaptureTheme,
) -> Result<(), CaptureError> {
    const GRID_RADIUS: i32 = 8; // 17x17 pixels
    const GRID_CELLS: i32 = GRID_RADIUS * 2 + 1;
    const CELL_PX: f64 = 7.0;

    let theme = &capture_theme.theme;
    let r = &theme.roles;
    let dark = theme.mode.is_dark();

    let phys_x = ((cursor.x / widget_w.max(1.0)) * f64::from(frame.width))
        .floor()
        .clamp(0.0, f64::from(frame.width.saturating_sub(1))) as i32;
    let phys_y = ((cursor.y / widget_h.max(1.0)) * f64::from(frame.height))
        .floor()
        .clamp(0.0, f64::from(frame.height.saturating_sub(1))) as i32;

    let fw = frame.width as i32;
    let fh = frame.height as i32;
    let center_idx =
        ((phys_y.clamp(0, fh - 1) as usize) * (frame.width as usize) + (phys_x.clamp(0, fw - 1) as usize)) * 4;
    let center_rgb = (
        frame.rgba[center_idx],
        frame.rgba[center_idx + 1],
        frame.rgba[center_idx + 2],
    );

    // Shape footer pixel-coordinate + hex readout via PangoCairo with tabular numerals (`"tnum" 1`)
    // before sizing the loupe so scaled fonts (`font_scale` up to 1.35) never clip horizontally.
    let info = format!(
        "{},{} #{:02x}{:02x}{:02x}",
        phys_x, phys_y, center_rgb.0, center_rgb.1, center_rgb.2
    );
    let mono_stack = capture_mono_font_stack(capture_theme);
    let mono_px = (10.5 * f64::from(theme.font_scale).clamp(0.85, 1.35)).clamp(9.5, 14.5);
    let info_layout =
        create_pango_layout_styled(cr, &info, &mono_stack, mono_px, Weight::Semibold, true);
    let (info_pw, info_ph) = info_layout.pixel_size();

    let grid_size = f64::from(GRID_CELLS) * CELL_PX;
    let footer_h = (f64::from(info_ph) + 12.0).max(26.0);
    let content_w = grid_size.max(f64::from(info_pw) + 22.0);
    let loupe_w = content_w + 8.0;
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

    let card_radius = f64::from(theme.geometry.card_radius_px).clamp(4.0, 14.0);
    let fill_alpha = hud_glass_fill_alpha(theme);

    cr.save()?;
    // Subtle polarity-aware ambient elevation shadow.
    rounded_rect_path(cr, lx - 1.5, ly + 3.0, loupe_w + 3.0, loupe_h + 2.0, card_radius + 1.5);
    cr.set_source_rgba(0.0, 0.0, 0.0, if dark { 0.28 } else { 0.11 });
    cr.fill()?;

    // Spatial Glass loupe card background + inset specular top rim + crisp accent border.
    rounded_rect_path(cr, lx, ly, loupe_w, loupe_h, card_radius);
    let (br, bg_c, bb, _) = Rgba::from_design_rgb(r.surface_card).to_cairo();
    cr.set_source_rgba(br, bg_c, bb, fill_alpha);
    cr.fill()?;
    draw_liquid_glass_specular_rim(cr, lx, ly, loupe_w, loupe_h, card_radius, dark)?;

    rounded_rect_path(cr, lx, ly, loupe_w, loupe_h, card_radius);
    let (ar, ag, ab, _) = Rgba::from_design_rgb(r.accent).to_cairo();
    cr.set_source_rgba(ar, ag, ab, 0.90);
    cr.set_line_width(1.5);
    cr.stroke()?;

    // Magnified pixel grid centered horizontally inside the card.
    let gx = lx + (loupe_w - grid_size) * 0.5;
    let gy = ly + 4.0;

    for dy in -GRID_RADIUS..=GRID_RADIUS {
        let sy = (phys_y + dy).clamp(0, fh - 1) as usize;
        for dx in -GRID_RADIUS..=GRID_RADIUS {
            let sx = (phys_x + dx).clamp(0, fw - 1) as usize;
            let idx = (sy * frame.width as usize + sx) * 4;
            let pr = frame.rgba[idx];
            let pg = frame.rgba[idx + 1];
            let pb = frame.rgba[idx + 2];
            cr.set_source_rgb(
                f64::from(pr) / 255.0,
                f64::from(pg) / 255.0,
                f64::from(pb) / 255.0,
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

    // Footer with color swatch + exact physical pixel coords & hex color shaped via PangoCairo.
    let footer_top = gy + grid_size + 4.0;
    let swatch_size = 12.0;
    let swatch_x = lx + 6.0;
    let swatch_y = (footer_top + (footer_h - swatch_size) * 0.5).round();
    rounded_rect_path(cr, swatch_x, swatch_y, swatch_size, swatch_size, 2.5);
    cr.set_source_rgb(
        f64::from(center_rgb.0) / 255.0,
        f64::from(center_rgb.1) / 255.0,
        f64::from(center_rgb.2) / 255.0,
    );
    cr.fill_preserve()?;
    cr.set_source_rgba(
        if dark { 1.0 } else { 0.08 },
        if dark { 1.0 } else { 0.11 },
        if dark { 1.0 } else { 0.15 },
        if dark { 0.35 } else { 0.25 },
    );
    cr.set_line_width(1.0);
    cr.stroke()?;

    let pole = if dark { Rgb::WHITE } else { Rgb::BLACK };
    let ink_rgb = r.ink.enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL);
    let (fr, fg_c, fb, _) = Rgba::from_design_rgb(ink_rgb).to_cairo();
    cr.set_source_rgba(fr, fg_c, fb, 0.96);
    cr.move_to(
        swatch_x + swatch_size + 6.0,
        (footer_top + (footer_h - f64::from(info_ph)) * 0.5).round(),
    );
    show_pango_layout(cr, &info_layout);

    cr.restore()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use cairo::{Format, ImageSurface};
    use niridesk_design::{
        ColorMode, EyeCareMode, default_preset, validate_single_language_copy,
    };
    use niridesk_wayland::{OutputTransform, ShmPixelFormat};

    use super::*;

    #[test]
    fn every_capture_ui_string_passes_strict_single_language_copy_validator() {
        for locale in UiLocale::ALL {
            for copy in collect_capture_ui_copy(locale) {
                assert_eq!(
                    validate_single_language_copy(locale, &copy),
                    Ok(()),
                    "capture UI string {copy:?} violated strict {locale:?} single-language policy"
                );
            }
        }
    }

    #[test]
    fn pango_hud_pills_loupe_scrim_and_corner_handles_render_cleanly_across_modes_and_profiles() {
        let frame = CapturedFrame {
            width: 320,
            height: 200,
            rgba: vec![96_u8; 320 * 200 * 4],
            logical_x: 0,
            logical_y: 0,
            logical_width: 320,
            logical_height: 200,
            scale: 1.0,
            output_name: Some("DP-1".into()),
            source_format: ShmPixelFormat::Xrgb8888,
            y_inverted: false,
            transform: OutputTransform::Normal,
        };

        let dark_theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
        let light_theme = default_preset().resolve(ColorMode::Light, EyeCareMode::Comfort, false);
        let (dr, dg, db, da) = backdrop_scrim_rgba(&dark_theme, false);
        let (lr, lg, lb, la) = backdrop_scrim_rgba(&light_theme, false);
        assert!(
            (lr + lg + lb) > (dr + dg + db) && la < da,
            "Light-mode scrim must be lighter and softer than Dark-mode veil"
        );

        for mode in ColorMode::ALL {
            for profile in CornerProfile::ALL {
                for locale in UiLocale::ALL {
                    let theme = default_preset()
                        .resolve_with_overrides(mode, EyeCareMode::Comfort, false, Some(0.86), Some(1.15))
                        .with_corner_profile(profile);
                    let ct = CaptureTheme { theme, locale };
                    let surface = ImageSurface::create(Format::ARgb32, 640, 360).unwrap();
                    let cr = Context::new(&surface).unwrap();

                    draw_corner_handles(
                        &cr,
                        RectF::new(80.0, 60.0, 240.0, 160.0),
                        Rgba::from_design_rgb(ct.theme.roles.accent),
                        profile,
                        mode.is_dark(),
                    )
                    .unwrap();
                    draw_centered_top_pill(
                        &cr,
                        640.0,
                        selecting_mode_badge(locale, true, false),
                        &ct,
                    )
                    .unwrap();
                    draw_hud_pill(
                        &cr,
                        80.0,
                        24.0,
                        640.0,
                        &format_selection_hud_text(Some("代码编辑器"), 240, 160, 300, 200),
                        &ct,
                    )
                    .unwrap();
                    draw_magnifier_loupe(
                        &cr,
                        &frame,
                        Point::new(160.0, 100.0),
                        640.0,
                        360.0,
                        &ct,
                    )
                    .unwrap();
                    drop(cr);
                    surface.flush();
                }
            }
        }
    }
}
