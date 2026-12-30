//! Top-level capture overlay and standalone editor window drivers, CSS installer,
//! monitor resolver, and post-close deferred OCR/QR/Save/Copy/Pin execution.
//!
//! Safety invariant: fullscreen exclusive layer-shell overlay is torn down strictly BEFORE
//! running deferred `tesseract` / QR / file / Pin operations so input is never frozen.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use niridesk_wayland::{CaptureRegion, CapturedFrame};

use crate::annotations::{AnnotationDocument, Rgba, ToolKind};
use crate::cli::{CaptureResult, DimensionsJson, GeometryJson, RegionArgs, SaveTarget};
use crate::error::CaptureError;
use crate::niri_snap::{RectF, SnapGuides, SnapSolver};
use crate::output::{
    captured_frame_to_surface, copy_png_to_clipboard, load_image_file_to_surface,
    resolve_save_path, run_ocr_on_png_bytes, surface_to_png_bytes, write_bytes_atomic,
};
use crate::pin_window::{PinViewState, run_pin_window_with_options};
use crate::qr_scan::scan_png_bytes_for_qr;
use crate::theme::CaptureTheme;

use super::LAYER_SHELL_NAMESPACE;
use super::copy::edit_window_title;
use super::pointer_kbd::attach_overlay_controllers;
use super::state::{CaptureSessionState, DraftGesture, OverlayPhase};
use super::toolbar::build_overlay_toolbar;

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

    if crate::overlay::layer_shell_supported() {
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
        copy_text_after_scan: args.copy_text,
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
    run_edit_window_with_options(file_path, output_path, copy_on_save, true)
}

pub(crate) fn run_edit_window_with_options(
    file_path: &Path,
    output_path: Option<&Path>,
    copy_on_save: bool,
    copy_text: bool,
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
        copy_text_after_scan: copy_text,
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


fn run_overlay_ui(
    win: gtk4::Window,
    state: Rc<RefCell<CaptureSessionState>>,
    capture_theme: CaptureTheme,
) -> Result<CaptureResult, CaptureError> {
    let locale = capture_theme.locale;
    let main_loop = glib::MainLoop::new(None, false);
    let ui = build_overlay_toolbar(&win, &state, &capture_theme, &main_loop);
    let root_overlay = ui.root_overlay.clone();
    let canvas = ui.canvas.clone();
    attach_overlay_controllers(&win, &state, &capture_theme, &main_loop, &ui);

    win.set_child(Some(&root_overlay));
    win.set_visible(true);
    // Layer-shell `KeyboardMode::Exclusive` + `wl_surface.commit` grants focus directly;
    // `win.present()` must never be called on a layer-shell surface because it triggers GTK4's
    // synchronous `xdg_activation_v1` `wl_display_dispatch_queue()` roundtrip (`serial=0`),
    // which can deadlock waiting on `xdg_activation_token_v1.done` (GTK 4.24.2 + Niri 26.04).
    // Note: temporary `state.borrow()` ends before `win.present()`, `canvas.grab_focus()`, and `main_loop.run()`.
    if state.borrow().is_standalone_edit || !crate::overlay::layer_shell_supported() {
        win.present();
    }
    win.queue_draw();
    canvas.grab_focus();
    main_loop.run();

    let copy_text = state.borrow().copy_text_after_scan;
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
            let mut qr_text = None;
            let mut qr_kind = None;
            let mut qr_summary = None;

            if ocr_on_select {
                let ocr = run_ocr_on_png_bytes(&png_bytes, ocr_lang.as_deref(), false)?;
                ocr_language = Some(ocr.language_used);
                ocr_text = Some(ocr.text);
            }
            if qr_on_select {
                let qr = scan_png_bytes_for_qr(&png_bytes, false)?;
                if let Some(primary) = qr.primary() {
                    qr_text = Some(primary.preferred_copy_text().to_string());
                    qr_kind = Some(primary.kind_slug().to_string());
                    qr_summary = Some(primary.summary(locale));
                }
            }
            if let Some(target_path) = resolve_save_path(&save_target) {
                saved_path = Some(write_bytes_atomic(&target_path, &png_bytes)?);
            }
            if copy_on_finish {
                copy_png_to_clipboard(&png_bytes)?;
                copied_image = true;
            }
            let (copied_ocr_text, copied_qr_text) = crate::recognition::copy_results(
                ocr_text.as_deref(),
                qr_text.as_deref(),
                copy_text && !copy_on_finish,
            );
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
            let pin_res = run_pin_window_with_options(
                surf,
                src_name.as_deref(),
                PinViewState::default(),
                copy_text,
            )?;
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
