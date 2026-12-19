//! Pure-Rust native Wayland screenshot, smart magnetic window-edge snapping, vector annotation,
//! pixel-level privacy redaction, and offline Tesseract OCR engine replacing `grim` + `slurp` + `satty`.

pub mod annotations;
pub mod cli;
pub mod error;
pub mod niri_snap;
pub mod output;
pub mod overlay;
pub mod self_test;
pub mod theme;

use std::path::PathBuf;

use selandia_wayland::ScreencopyClient;

pub use annotations::{
    ANNOTATION_SWATCHES, AnnotationDocument, AnnotationItem, AnnotationShape, Point, RedactionMode,
    Rgba, STROKE_WIDTH_PRESETS, ToolKind, apply_blur_region, apply_pixelate_region,
    render_annotated_surface,
};
pub use cli::{
    CLI_HELP_TEXT, CaptureResult, CliCommand, DimensionsJson, EditArgs, GeometryJson, RegionArgs,
    SaveTarget, ScreenArgs, WindowArgs, parse_cli_args,
};
pub use error::CaptureError;
pub use niri_snap::{
    DEFAULT_SNAP_THRESHOLD_PX, DragSnapResult, RectF, SnapGuides, SnapSolver, SnapTarget,
    SnapTargetKind,
};
pub use output::{
    OcrResult, captured_frame_to_surface, copy_png_to_clipboard, copy_text_to_clipboard,
    default_screenshots_dir, list_installed_tesseract_langs, load_image_file_to_surface,
    parse_tesseract_list_langs, png_bytes_to_surface, resolve_ocr_language_spec, resolve_save_path,
    run_ocr_on_png_bytes, surface_to_png_bytes, unique_screenshot_path, write_bytes_atomic,
};
pub use overlay::{LAYER_SHELL_NAMESPACE, run_edit_window, run_region_overlay};
pub use self_test::{SelfTestCheck, SelfTestReport, run_self_test};
pub use theme::CaptureTheme;

/// Execute `selandia-capture screen` directly via pure-Rust `zwlr_screencopy_manager_v1`.
pub fn execute_screen_capture(args: &ScreenArgs) -> Result<CaptureResult, CaptureError> {
    let mut client = ScreencopyClient::connect()?;
    let frame = client.capture_output(args.output_name.as_deref(), args.show_cursor)?;
    let surf = captured_frame_to_surface(&frame)?;
    let png_bytes = surface_to_png_bytes(&surf)?;

    let saved_path: Option<PathBuf> = if let Some(path) = resolve_save_path(&args.save) {
        Some(write_bytes_atomic(&path, &png_bytes)?)
    } else {
        None
    };

    let mut copied_image = false;
    if args.copy {
        copy_png_to_clipboard(&png_bytes)?;
        copied_image = true;
    }

    Ok(CaptureResult {
        mode: "screen".into(),
        geometry: Some(GeometryJson {
            x: frame.logical_x,
            y: frame.logical_y,
            width: frame.logical_width,
            height: frame.logical_height,
        }),
        physical_size: Some(DimensionsJson {
            width: frame.width,
            height: frame.height,
        }),
        saved_path,
        copied_image,
        ocr_text: None,
        ocr_language: None,
        copied_ocr_text: false,
        annotations_count: 0,
        cancelled: false,
    })
}

/// Execute `selandia-capture window` by locating the focused window via Niri IPC (with monitor
/// fallback) and capturing its exact logical region via `zwlr_screencopy_manager_v1`.
pub fn execute_window_capture(args: &WindowArgs) -> Result<CaptureResult, CaptureError> {
    let mut client = ScreencopyClient::connect()?;
    let outputs = client.outputs();
    let solver = SnapSolver::snapshot_live(&outputs);
    let focused = solver
        .focused_window()
        .ok_or(CaptureError::NoFocusedWindow)?;

    let region = focused.rect.to_capture_region();
    let frame = client.capture_output_region(
        focused.output_name.as_deref(),
        region,
        args.show_cursor,
    )?;
    let surf = captured_frame_to_surface(&frame)?;
    let png_bytes = surface_to_png_bytes(&surf)?;

    let saved_path: Option<PathBuf> = if let Some(path) = resolve_save_path(&args.save) {
        Some(write_bytes_atomic(&path, &png_bytes)?)
    } else {
        None
    };

    let mut copied_image = false;
    if args.copy {
        copy_png_to_clipboard(&png_bytes)?;
        copied_image = true;
    }

    Ok(CaptureResult {
        mode: "window".into(),
        geometry: Some(GeometryJson {
            x: frame.logical_x,
            y: frame.logical_y,
            width: frame.logical_width,
            height: frame.logical_height,
        }),
        physical_size: Some(DimensionsJson {
            width: frame.width,
            height: frame.height,
        }),
        saved_path,
        copied_image,
        ocr_text: None,
        ocr_language: None,
        copied_ocr_text: false,
        annotations_count: 0,
        cancelled: false,
    })
}

/// Execute `selandia-capture region`: freeze active monitor via `zwlr_screencopy_manager_v1`,
/// snapshot Niri magnetic window targets, and launch the fullscreen GTK4 layer-shell overlay.
pub fn execute_region_capture(args: &RegionArgs) -> Result<CaptureResult, CaptureError> {
    let mut client = ScreencopyClient::connect()?;
    let outputs = client.outputs();
    let solver = SnapSolver::snapshot_live(&outputs);

    // Default to the focused output from Niri when --output was not specified.
    let target_output_name = args.output_name.clone().or_else(|| {
        solver
            .targets
            .iter()
            .find(|t| t.kind == SnapTargetKind::Output && t.is_focused)
            .and_then(|t| t.output_name.clone())
    });

    let frame = client.capture_output(target_output_name.as_deref(), args.show_cursor)?;
    run_region_overlay(frame, solver, args)
}

/// Execute `selandia-capture edit <FILE>`.
pub fn execute_edit(args: &EditArgs) -> Result<CaptureResult, CaptureError> {
    run_edit_window(&args.file, args.output.as_deref(), args.copy)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headless_self_test_report_passes_all_checks() {
        let report = run_self_test().expect("headless self-test must pass");
        assert!(report.passed);
        assert_eq!(report.checks.len(), 5);
        for check in &report.checks {
            assert!(check.passed, "check {} failed: {}", check.name, check.detail);
        }
    }

    #[test]
    fn capture_theme_generates_valid_selandia_design_css() {
        let ct = CaptureTheme::load_active();
        let css = ct.build_gtk4_css();
        assert!(selandia_design::find_gtk416_css_tokens(&css).is_empty());
        assert!(css.contains(".nyx-capture-toolbar"));
        assert!(css.contains("button.nyx-capture-tool.active"));
    }

    #[test]
    fn offline_tesseract_ocr_recognizes_rendered_text_without_touching_clipboard() {
        if !output::command_in_path("tesseract") {
            return;
        }
        let surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 420, 120).unwrap();
        {
            let cr = cairo::Context::new(&surf).unwrap();
            cr.set_source_rgb(1.0, 1.0, 1.0);
            cr.paint().unwrap();
            cr.set_source_rgb(0.0, 0.0, 0.0);
            cr.select_font_face("sans-serif", cairo::FontSlant::Normal, cairo::FontWeight::Bold);
            cr.set_font_size(42.0);
            cr.move_to(24.0, 74.0);
            cr.show_text("SELANDIA 2026").unwrap();
        }
        let png = surface_to_png_bytes(&surf).unwrap();
        let res = run_ocr_on_png_bytes(&png, None, false).expect("tesseract OCR should succeed");
        assert!(!res.copied_to_clipboard);
        assert!(
            res.text.to_ascii_uppercase().contains("SELANDIA"),
            "unexpected OCR output: '{}' (lang={})",
            res.text,
            res.language_used
        );
    }
}
