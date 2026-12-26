//! Headless CLI, OCR, pin sticker, QR parser, and native recorder self-tests.
//!
//! # Responsibilities
//! - Verifies CLI argument parsing (`region`/`screen`/`window`/`edit`/`pin`/`--self-test`) and the
//!   offline Tesseract OCR language fallback resolver (`chi_sim+eng` -> `eng`).
//! - Verifies pin sticker opacity/scale clamping, numeric parsing, reset behavior, and GTK 4.12
//!   flattened CSS guardrails (zero GTK 4.16+ token leakage).
//! - Verifies Wi-Fi QR escape decoding, `zbarimg` output classification, hardware encoder backend
//!   selection, portal request path generation, FFmpeg args, and optional synthetic MP4 encode.
//!
//! # Non-Responsibilities
//! - Does NOT spawn GUI windows, access user cameras/screens, or fail when optional tools
//!   (`zbarimg`, `ffmpeg`) are absent from `$PATH`.

use std::path::PathBuf;

use crate::cli::{CliCommand, SaveTarget, parse_cli_args};
use crate::error::CaptureError;
use crate::output::{find_command_in_path, parse_tesseract_list_langs, resolve_ocr_language_spec};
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

pub(super) fn check_cli_and_ocr() -> Result<String, CaptureError> {
    match parse_cli_args([
        "region",
        "--annotate",
        "--ocr",
        "--save",
        "/tmp/x.png",
        "--json",
    ])? {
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
                && e.output
                    .as_deref()
                    .is_some_and(|p| p.as_os_str() == "/tmp/out.png") => {}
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

    let langs_both =
        parse_tesseract_list_langs("List of available languages (3):\nchi_sim\neng\nosd\n");
    let langs_eng = vec!["eng".to_string()];
    if resolve_ocr_language_spec(None, &langs_both) != "chi_sim+eng"
        || resolve_ocr_language_spec(None, &langs_eng) != "eng"
    {
        return Err(CaptureError::SelfTest(
            "OCR lang fallback resolver failed".into(),
        ));
    }

    Ok(
        "CLI subcommands (region/screen/window/edit/pin/--self-test) + OCR chi_sim+eng->eng resolver verified"
            .into(),
    )
}

pub(super) fn check_pin_sticker() -> Result<String, CaptureError> {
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
        return Err(CaptureError::SelfTest(
            "pin numeric CLI parser mismatch".into(),
        ));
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

pub(super) fn check_qr_scanner() -> Result<String, CaptureError> {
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
        return Err(CaptureError::SelfTest(
            "zbarimg raw stdout parser mismatch".into(),
        ));
    }
    let _ = find_command_in_path("zbarimg");
    Ok("Wi-Fi QR escaping + URL/text classification + optional zbarimg probe verified".into())
}

pub(super) fn check_native_recorder() -> Result<String, CaptureError> {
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
        return Err(CaptureError::SelfTest(
            "VA-API encoder selection mismatch".into(),
        ));
    }
    let nvenc = select_encoder_backend(Some("nvidia"), fake_encoders, RecordCodecArg::H264, None);
    if nvenc.backend != HardwareEncoderBackend::Nvenc || nvenc.ffmpeg_encoder != "h264_nvenc" {
        return Err(CaptureError::SelfTest(
            "NVENC encoder selection mismatch".into(),
        ));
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
        return Err(CaptureError::SelfTest(
            "ffmpeg args missing faststart".into(),
        ));
    }
    if find_command_in_path("ffmpeg").is_some() {
        let bytes = verify_synthetic_encode_mp4()?;
        Ok(format!(
            "VA-API/NVENC selection + portal path + synthetic 64x64 MP4 ({bytes} bytes) verified"
        ))
    } else {
        Ok("VA-API/NVENC selection + portal path verified (ffmpeg absent in PATH)".into())
    }
}
