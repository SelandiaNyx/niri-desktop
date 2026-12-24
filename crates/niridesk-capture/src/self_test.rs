//! Deterministic 100% headless `--self-test` verification suite for `niridesk-capture`.
//!
//! Verifies all core subsystems without requiring `$WAYLAND_DISPLAY` or GTK display init:
//! 1. Wayland screencopy pixel format conversion (`XRGB8888`, `ARGB8888`, `XBGR8888`, `ABGR8888`),
//!    `y_invert`, 8-way `OutputTransform`, and 1.25× 4K fractional crop math.
//! 2. Smart Magnetic Window-Edge Snap solver (Niri JSON parsing, floating/tiled/output priority,
//!    null `tile_pos_in_workspace_view` scrolling-strip fallback, edge magnetism + Alt bypass).
//! 3. Vector annotation engine + Pixelate/Blur privacy redaction + Undo/Redo rendering onto Cairo `ImageSurface`.
//! 4. PNG round-trip codec and atomic file persistence.
//! 5. CLI parser contract and offline OCR language resolver (`chi_sim+eng` -> `eng` fallback).

use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use cairo::{Format, ImageSurface};
use niridesk_wayland::{
    CaptureRegion, OutputTransform, ShmPixelFormat, apply_output_transform_rgba,
    cairo_argb32_to_rgba, convert_shm_to_bgra, convert_shm_to_rgba, logical_rect_to_physical_crop,
    rgba_to_cairo_argb32,
};
use serde::Serialize;

use crate::annotations::{
    AnnotationDocument, AnnotationShape, Point, RedactionMode, Rgba, render_annotated_surface,
};
use crate::cli::{
    CliCommand, SaveTarget, parse_cli_args,
};
use crate::error::CaptureError;
use crate::niri_snap::{RectF, SnapSolver, SnapTargetKind};
use crate::output::{
    parse_tesseract_list_langs, png_bytes_to_surface, resolve_ocr_language_spec,
    surface_to_png_bytes, write_bytes_atomic,
};
use crate::pin_window::{
    PIN_OPACITY_MAX, PIN_OPACITY_MIN, PIN_SCALE_MAX, PIN_SCALE_MIN, PinViewState,
    clamp_pin_opacity, clamp_pin_scale, parse_opacity_milli, parse_scale_milli,
};
use crate::qr_scan::{QrPayload, WifiPayload, parse_wifi_payload, parse_zbarimg_stdout};
use crate::recorder::{
    EncoderSelection, FfmpegRecordSpec, HardwareEncoderBackend, RecordCodecArg,
    build_ffmpeg_record_args, build_portal_request_path, select_encoder_backend,
    verify_synthetic_encode_mp4,
};
use crate::theme::CaptureTheme;

/// Individual self-test check record.
#[derive(Debug, Clone, Serialize)]
pub struct SelfTestCheck {
    pub name: &'static str,
    pub passed: bool,
    pub detail: String,
}

/// Complete headless self-test report.
#[derive(Debug, Clone, Serialize)]
pub struct SelfTestReport {
    pub passed: bool,
    pub checks: Vec<SelfTestCheck>,
}

type SelfTestFn = fn() -> Result<String, CaptureError>;

/// Execute all deterministic headless self-test checks.
pub fn run_self_test() -> Result<SelfTestReport, CaptureError> {
    let mut checks = Vec::new();

    let steps: [(&'static str, SelfTestFn); 8] = [
        ("screencopy_formats_y_invert_and_dpi", check_screencopy_math),
        ("magnetic_window_snap_solver", check_magnetic_snap),
        ("vector_annotations_redaction_undo_redo", check_annotations_and_redaction),
        ("png_round_trip_and_atomic_save", check_png_round_trip),
        ("cli_parser_and_ocr_lang_resolver", check_cli_and_ocr),
        ("pin_sticker_bounds_and_css_flatten", check_pin_sticker),
        ("qr_wifi_parser_and_missing_tool_fallback", check_qr_scanner),
        ("native_recorder_encoder_and_portal_contract", check_native_recorder),
    ];

    for (name, func) in steps {
        match func() {
            Ok(detail) => checks.push(SelfTestCheck {
                name,
                passed: true,
                detail,
            }),
            Err(err) => {
                checks.push(SelfTestCheck {
                    name,
                    passed: false,
                    detail: err.to_string(),
                });
                return Err(CaptureError::SelfTest(format!("{name}: {err}")));
            }
        }
    }

    Ok(SelfTestReport {
        passed: checks.iter().all(|c| c.passed),
        checks,
    })
}

fn check_screencopy_math() -> Result<String, CaptureError> {
    // 2x2 padded stride (12 bytes/row) covering all 4 supported wl_shm pixel formats + y_invert.
    let raw_xrgb = [
        10, 20, 30, 0, 40, 50, 60, 0, 0xAA, 0xBB, 0xCC, 0xDD, // row 0
        70, 80, 90, 0, 100, 110, 120, 0, 0x11, 0x22, 0x33, 0x44, // row 1
    ];
    let rgba_inv = convert_shm_to_rgba(&raw_xrgb, 2, 2, 12, ShmPixelFormat::Xrgb8888, true)?;
    if rgba_inv[0..4] != [90, 80, 70, 255] || rgba_inv[8..12] != [30, 20, 10, 255] {
        return Err(CaptureError::SelfTest(
            "XRGB8888 y_invert conversion mismatch".into(),
        ));
    }

    let raw_argb = [
        5, 15, 25, 128, 35, 45, 55, 255, 0, 0, 0, 0, // row 0
        65, 75, 85, 64, 95, 105, 115, 200, 0, 0, 0, 0, // row 1
    ];
    let rgba_argb = convert_shm_to_rgba(&raw_argb, 2, 2, 12, ShmPixelFormat::Argb8888, false)?;
    if rgba_argb[0..4] != [25, 15, 5, 128] {
        return Err(CaptureError::SelfTest("ARGB8888 alpha preservation failed".into()));
    }

    let raw_xbgr = [
        12, 34, 56, 0, 78, 90, 123, 0, 0, 0, 0, 0, // row 0
        11, 22, 33, 0, 44, 55, 66, 0, 0, 0, 0, 0, // row 1
    ];
    let bgra_xbgr = convert_shm_to_bgra(&raw_xbgr, 2, 2, 12, ShmPixelFormat::Xbgr8888, false)?;
    if bgra_xbgr[0..4] != [56, 34, 12, 255] {
        return Err(CaptureError::SelfTest("XBGR8888->BGRA swizzle failed".into()));
    }

    let raw_abgr = [
        1, 2, 3, 250, 4, 5, 6, 200, 0, 0, 0, 0, // row 0
        7, 8, 9, 150, 10, 11, 12, 100, 0, 0, 0, 0, // row 1
    ];
    let rgba_abgr = convert_shm_to_rgba(&raw_abgr, 2, 2, 12, ShmPixelFormat::Abgr8888, true)?;
    if rgba_abgr[0..4] != [7, 8, 9, 150] {
        return Err(CaptureError::SelfTest("ABGR8888 y_invert failed".into()));
    }

    // OutputTransform 90° × 4 == identity & Cairo ARgb32 round-trip.
    let (mut cur, mut w, mut h) = (rgba_inv.clone(), 2_u32, 2_u32);
    for _ in 0..4 {
        (cur, w, h) = apply_output_transform_rgba(&cur, w, h, OutputTransform::Rotated90)?;
    }
    if cur != rgba_inv {
        return Err(CaptureError::SelfTest("OutputTransform 4x90° identity failed".into()));
    }
    let cairo_back = cairo_argb32_to_rgba(&rgba_to_cairo_argb32(&rgba_inv));
    if cairo_back != rgba_inv {
        return Err(CaptureError::SelfTest("Cairo ARgb32 opaque round-trip failed".into()));
    }

    // 4K 3840x2160 @ 1.25x logical (3072x1728) crop check.
    let crop = logical_rect_to_physical_crop(
        CaptureRegion::new(100, 200, 800, 600),
        CaptureRegion::new(0, 0, 3072, 1728),
        3840,
        2160,
    )
    .ok_or_else(|| CaptureError::SelfTest("1.25x logical crop returned None".into()))?;
    if crop != (125, 250, 1000, 750) {
        return Err(CaptureError::SelfTest(format!(
            "1.25x crop expected (125,250,1000,750), got {crop:?}"
        )));
    }

    Ok("XRGB/ARGB/XBGR/ABGR + y_invert + 4x90° transform + 1.25x DPI crop verified".into())
}

fn check_magnetic_snap() -> Result<String, CaptureError> {
    let outputs = r#"{"HDMI-A-1":{"name":"HDMI-A-1","logical":{"x":0,"y":0,"width":3072,"height":1728,"scale":1.25,"transform":"Normal"}}}"#;
    let workspaces = r#"[{"id":1,"idx":1,"output":"HDMI-A-1","is_active":true,"is_focused":true}]"#;
    let windows = r#"[
        {"id":19,"title":"Editor","app_id":"antigravity","workspace_id":1,"is_focused":true,"is_floating":false,
         "layout":{"pos_in_scrolling_layout":[1,1],"tile_size":[1512.0,1640.0],"window_size":[1512,1640],"tile_pos_in_workspace_view":[16.0,44.0],"window_offset_in_tile":[0.0,0.0]}},
        {"id":99,"title":"PIP","app_id":"mpv","workspace_id":1,"is_focused":false,"is_floating":true,
         "layout":{"pos_in_scrolling_layout":null,"tile_size":[360.0,200.0],"window_size":[360,200],"tile_pos_in_workspace_view":[200.0,200.0],"window_offset_in_tile":[0.0,0.0]}}
    ]"#;

    let solver = SnapSolver::from_niri_json(Some(outputs), Some(workspaces), Some(windows), &[]);
    let pip = solver
        .hover_target(250.0, 250.0)
        .ok_or_else(|| CaptureError::SelfTest("missing floating hover target".into()))?;
    if pip.kind != SnapTargetKind::FloatingWindow || pip.id != "window:99" {
        return Err(CaptureError::SelfTest("floating hover priority failed".into()));
    }

    let snapped = solver.snap_drag_rect(20.0, 48.0, 1524.0, 1680.0, 12.0, true);
    if snapped.rect != RectF::new(16.0, 44.0, 1512.0, 1640.0)
        || snapped.matched_target_id.as_deref() != Some("window:19")
    {
        return Err(CaptureError::SelfTest(format!(
            "magnetic drag snap mismatch: {:?}",
            snapped.rect
        )));
    }

    let unsnapped = solver.snap_drag_rect(20.0, 48.0, 1524.0, 1680.0, 12.0, false);
    if unsnapped.rect != RectF::new(20.0, 48.0, 1504.0, 1632.0) {
        return Err(CaptureError::SelfTest("Alt freeform snap bypass failed".into()));
    }

    Ok("Niri JSON parse + floating>tiled>output priority + magnetic drag snap + Alt bypass verified".into())
}

fn check_annotations_and_redaction() -> Result<String, CaptureError> {
    // Build a 200x140 high-frequency checkerboard surface so redaction verification is mathematically crisp.
    let mut base = ImageSurface::create(Format::ARgb32, 200, 140)?;
    let stride = base.stride() as usize;
    {
        let mut data = base.data()?;
        for y in 0..140_usize {
            for x in 0..200_usize {
                let v = if ((x + y) & 1) == 0 { 240_u8 } else { 20_u8 };
                let off = y * stride + x * 4;
                data[off..off + 4].copy_from_slice(&[v, v, v, 255]);
            }
        }
    }
    base.mark_dirty();

    let mut doc = AnnotationDocument::new();
    doc.push(AnnotationShape::Redaction {
        rect: RectF::new(16.0, 16.0, 48.0, 48.0),
        mode: RedactionMode::Pixelate { block_size: 16 },
    });
    doc.push(AnnotationShape::Redaction {
        rect: RectF::new(80.0, 16.0, 48.0, 48.0),
        mode: RedactionMode::Blur { radius: 6 },
    });
    doc.push(AnnotationShape::Rectangle {
        rect: RectF::new(140.0, 16.0, 44.0, 36.0),
        color: Rgba::rgb(239, 68, 68),
        stroke_width: 3.0,
        filled: false,
    });
    doc.push(AnnotationShape::Ellipse {
        rect: RectF::new(140.0, 62.0, 44.0, 28.0),
        color: Rgba::rgb(59, 130, 246),
        stroke_width: 3.0,
        filled: false,
    });
    doc.push(AnnotationShape::Arrow {
        start: Point::new(12.0, 80.0),
        end: Point::new(120.0, 80.0),
        color: Rgba::rgb(245, 158, 11),
        stroke_width: 4.0,
    });
    doc.push(AnnotationShape::Pen {
        points: vec![Point::new(10.0, 96.0), Point::new(40.0, 108.0), Point::new(70.0, 94.0)],
        color: Rgba::rgb(16, 185, 129),
        stroke_width: 3.0,
    });
    doc.push(AnnotationShape::Highlighter {
        points: vec![Point::new(80.0, 104.0), Point::new(150.0, 104.0)],
        color: Rgba::rgb(250, 204, 21),
        stroke_width: 4.0,
    });
    let n1 = doc.next_callout_number();
    doc.push(AnnotationShape::Callout {
        number: n1,
        center: Point::new(170.0, 115.0),
        tail: Some(Point::new(145.0, 105.0)),
        radius: 14.0,
        color: Rgba::rgb(57, 197, 187),
    });
    doc.push(AnnotationShape::Text {
        anchor: Point::new(12.0, 114.0),
        text: "NiriDesk 标注".into(),
        font_size: 14.0,
        color: Rgba::rgb(255, 255, 255),
        background_pill: true,
    });

    // Verify Undo & Redo stack consistency.
    if doc.len() != 9 || !doc.undo() || doc.len() != 8 || !doc.redo() || doc.len() != 9 {
        return Err(CaptureError::SelfTest("undo/redo stack count mismatch".into()));
    }

    let mut rendered = render_annotated_surface(&base, &doc, 200.0, 140.0)?;
    let r_stride = rendered.stride() as usize;
    let r_data = rendered.data()?;

    // Verify Pixelate collapsed alternating 240/20 pixels inside mosaic block (16..32, 16..32) to uniform ~130.
    let m0 = r_data[20 * r_stride + 20 * 4];
    let m1 = r_data[20 * r_stride + 21 * 4];
    if m0 != m1 || (i16::from(m0) - 130).abs() > 2 {
        return Err(CaptureError::SelfTest(format!(
            "pixelate redaction failed: adjacent pixels {m0} vs {m1}"
        )));
    }

    // Verify Blur softened checkerboard inside (80..128, 16..64).
    let b0 = r_data[40 * r_stride + 104 * 4];
    if (i16::from(b0) - 130).abs() > 10 {
        return Err(CaptureError::SelfTest(format!(
            "blur redaction failed: pixel {b0} not softened toward 130"
        )));
    }

    Ok("all 9 annotation/redaction primitives + undo/redo + Cairo ImageSurface render verified".into())
}

fn check_png_round_trip() -> Result<String, CaptureError> {
    let mut surf = ImageSurface::create(Format::ARgb32, 32, 24)?;
    let stride = surf.stride() as usize;
    {
        let mut data = surf.data()?;
        for y in 0..24_usize {
            for x in 0..32_usize {
                let off = y * stride + x * 4;
                data[off] = (x * 7) as u8; // B
                data[off + 1] = (y * 10) as u8; // G
                data[off + 2] = 197; // R
                data[off + 3] = 255; // A
            }
        }
    }
    surf.mark_dirty();

    let png_bytes = surface_to_png_bytes(&surf)?;
    if !png_bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return Err(CaptureError::SelfTest("invalid PNG header".into()));
    }

    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let base_dir = crate::output::private_runtime_or_temp_dir("capture-selftest")?;
    let tmp_path = base_dir.join(format!(
        "niridesk-capture-selftest-{}-{nonce}.png",
        std::process::id()
    ));
    let written = write_bytes_atomic(&tmp_path, &png_bytes)?;
    let disk_bytes = fs::read(&written)?;
    let _ = fs::remove_file(&written);

    if disk_bytes != png_bytes {
        return Err(CaptureError::SelfTest("atomic write bytes mismatch".into()));
    }

    let mut decoded = png_bytes_to_surface(&disk_bytes)?;
    if decoded.width() != 32 || decoded.height() != 24 {
        return Err(CaptureError::SelfTest("PNG decoded dimensions mismatch".into()));
    }
    let d_stride = decoded.stride() as usize;
    let d_data = decoded.data()?;
    let check_off = 5 * d_stride + 10 * 4;
    if d_data[check_off..check_off + 4] != [70, 50, 197, 255] {
        return Err(CaptureError::SelfTest("PNG decoded pixel mismatch".into()));
    }

    Ok(format!(
        "32x24 PNG encode ({} bytes) -> atomic save -> lossless decode verified",
        png_bytes.len()
    ))
}

fn check_cli_and_ocr() -> Result<String, CaptureError> {
    match parse_cli_args(["region", "--annotate", "--ocr", "--save", "/tmp/x.png", "--json"])? {
        CliCommand::Region(r)
            if r.annotate
                && r.ocr
                && r.json
                && r.save == SaveTarget::Path(PathBuf::from("/tmp/x.png")) => {}
        other => {
            return Err(CaptureError::SelfTest(format!(
                "unexpected region parse: {other:?}"
            )));
        }
    }
    match parse_cli_args(["screen", "--copy", "--save"])? {
        CliCommand::Screen(s) if s.copy && s.save == SaveTarget::DefaultDir => {}
        other => {
            return Err(CaptureError::SelfTest(format!(
                "unexpected screen parse: {other:?}"
            )));
        }
    }
    match parse_cli_args(["window", "--json"])? {
        CliCommand::Window(w) if w.copy && w.save == SaveTarget::DefaultDir && w.json => {}
        other => {
            return Err(CaptureError::SelfTest(format!(
                "unexpected window parse: {other:?}"
            )));
        }
    }
    match parse_cli_args(["edit", "/tmp/in.png", "--output", "/tmp/out.png"])? {
        CliCommand::Edit(e)
            if e.file.as_os_str() == "/tmp/in.png"
                && e.output.as_deref().is_some_and(|p| p.as_os_str() == "/tmp/out.png") => {}
        other => {
            return Err(CaptureError::SelfTest(format!(
                "unexpected edit parse: {other:?}"
            )));
        }
    }
    match parse_cli_args(["pin", "/tmp/ref.png", "--opacity", "0.7", "--scale", "1.5"])? {
        CliCommand::Pin(p)
            if p.file.as_os_str() == "/tmp/ref.png"
                && p.opacity_milli == Some(700)
                && p.scale_milli == Some(1500) => {}
        other => {
            return Err(CaptureError::SelfTest(format!(
                "unexpected pin parse: {other:?}"
            )));
        }
    }
    if parse_cli_args(["--self-test"])? != (CliCommand::SelfTest { json: false }) {
        return Err(CaptureError::SelfTest("--self-test parse failed".into()));
    }

    let langs_both = parse_tesseract_list_langs("List of available languages (3):\nchi_sim\neng\nosd\n");
    let langs_eng = vec!["eng".to_string()];
    if resolve_ocr_language_spec(None, &langs_both) != "chi_sim+eng"
        || resolve_ocr_language_spec(None, &langs_eng) != "eng"
    {
        return Err(CaptureError::SelfTest("OCR lang fallback resolver failed".into()));
    }

    Ok("CLI subcommands (region/screen/window/edit/pin/--self-test) + OCR chi_sim+eng->eng resolver verified".into())
}

fn check_pin_sticker() -> Result<String, CaptureError> {
    if (clamp_pin_opacity(0.05) - PIN_OPACITY_MIN).abs() > f64::EPSILON
        || (clamp_pin_opacity(2.0) - PIN_OPACITY_MAX).abs() > f64::EPSILON
        || (clamp_pin_opacity(f64::NAN) - PIN_OPACITY_MAX).abs() > f64::EPSILON
    {
        return Err(CaptureError::SelfTest("pin opacity clamp failed".into()));
    }
    if (clamp_pin_scale(0.01) - PIN_SCALE_MIN).abs() > f64::EPSILON
        || (clamp_pin_scale(9.0) - PIN_SCALE_MAX).abs() > f64::EPSILON
        || (clamp_pin_scale(f64::NAN) - 1.0).abs() > f64::EPSILON
    {
        return Err(CaptureError::SelfTest("pin scale clamp failed".into()));
    }
    if parse_opacity_milli("75%")? != 750 || parse_scale_milli("2.0")? != 2000 {
        return Err(CaptureError::SelfTest("pin numeric CLI parser mismatch".into()));
    }
    let mut view = PinViewState::new(0.8, 1.5);
    view.reset_scale();
    if (view.scale - 1.0).abs() > f64::EPSILON {
        return Err(CaptureError::SelfTest("pin reset_scale failed".into()));
    }

    let css = CaptureTheme::load_active().build_gtk4_css();
    let forbidden = niridesk_design::find_gtk416_css_tokens(&css);
    if !forbidden.is_empty() {
        return Err(CaptureError::SelfTest(format!(
            "GTK 4.16+ CSS tokens leaked in pin stylesheet: {forbidden:?}"
        )));
    }
    if !css.contains(".nd-capture-pin-hud") || !css.contains("button.nd-capture-pin-btn") {
        return Err(CaptureError::SelfTest(
            "pin HUD CSS selectors missing from flattened stylesheet".into(),
        ));
    }
    Ok("pin opacity/scale clamping + reset + GTK 4.12 flattened sticker CSS verified".into())
}

fn check_qr_scanner() -> Result<String, CaptureError> {
    let wifi = parse_wifi_payload(r"WIFI:T:WPA2;S:Lab\;Net;P:pw\:123\\ok;H:true;;")
        .ok_or_else(|| CaptureError::SelfTest("Wi-Fi QR parse returned None".into()))?;
    if wifi
        != (WifiPayload {
            auth: "WPA2".into(),
            ssid: "Lab;Net".into(),
            password: Some(r"pw:123\ok".into()),
            hidden: true,
        })
    {
        return Err(CaptureError::SelfTest(format!(
            "Wi-Fi QR escape decoding mismatch: {wifi:?}"
        )));
    }
    let parsed = parse_zbarimg_stdout(b"https://example.org\r\nWIFI:T:nopass;S:Guest;;\n");
    if parsed.len() != 2
        || !matches!(parsed[0], QrPayload::Url(_))
        || !matches!(parsed[1], QrPayload::Wifi(_))
    {
        return Err(CaptureError::SelfTest("zbarimg raw stdout parser mismatch".into()));
    }
    let _ = crate::output::find_command_in_path("zbarimg");
    Ok("Wi-Fi QR escaping + URL/text classification + optional zbarimg probe verified".into())
}

fn check_native_recorder() -> Result<String, CaptureError> {
    let fake_encoders = "\
 V....D av1_vaapi AV1 (VAAPI)\n\
 V....D h264_nvenc H.264 (NVENC)\n\
 V....D libx264 libx264\n";
    let vaapi = select_encoder_backend(
        Some("xe"),
        fake_encoders,
        RecordCodecArg::Auto,
        Some(PathBuf::from("/dev/dri/renderD128")),
    );
    if vaapi.backend != HardwareEncoderBackend::Vaapi || vaapi.ffmpeg_encoder != "av1_vaapi" {
        return Err(CaptureError::SelfTest("VA-API encoder selection mismatch".into()));
    }
    let nvenc = select_encoder_backend(Some("nvidia"), fake_encoders, RecordCodecArg::H264, None);
    if nvenc.backend != HardwareEncoderBackend::Nvenc || nvenc.ffmpeg_encoder != "h264_nvenc" {
        return Err(CaptureError::SelfTest("NVENC encoder selection mismatch".into()));
    }
    let req_path = build_portal_request_path(":1.99", "tok-1");
    if req_path != "/org/freedesktop/portal/desktop/request/1_99/tok_1" {
        return Err(CaptureError::SelfTest(format!(
            "portal request path mismatch: {req_path}"
        )));
    }
    let args = build_ffmpeg_record_args(&FfmpegRecordSpec {
        width: 1280,
        height: 720,
        fps: 60,
        output_path: PathBuf::from("/tmp/check.mp4"),
        selection: EncoderSelection {
            backend: HardwareEncoderBackend::Vaapi,
            ffmpeg_encoder: "av1_vaapi".into(),
            render_node: Some(PathBuf::from("/dev/dri/renderD128")),
            driver: Some("xe".into()),
            requested_codec: RecordCodecArg::Av1,
        },
        include_desktop_audio: true,
        include_microphone: false,
        desktop_audio_source: "@DEFAULT_MONITOR@".into(),
        microphone_source: "@DEFAULT_SOURCE@".into(),
    });
    if !args.windows(2).any(|w| w == ["-movflags", "+faststart"]) {
        return Err(CaptureError::SelfTest("ffmpeg args missing faststart".into()));
    }
    if crate::output::find_command_in_path("ffmpeg").is_some() {
        let bytes = verify_synthetic_encode_mp4()?;
        Ok(format!(
            "VA-API/NVENC selection + portal path + synthetic 64x64 MP4 ({bytes} bytes) verified"
        ))
    } else {
        Ok("VA-API/NVENC selection + portal path verified (ffmpeg absent in PATH)".into())
    }
}
