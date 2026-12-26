//! Deterministic 100% headless `--self-test` verification suite for `niridesk-capture`.
//!
//! # Responsibilities
//! - Coordinates all 8 headless verification checks without requiring `$WAYLAND_DISPLAY` or GTK
//!   display initialization, exposing [`SelfTestCheck`], [`SelfTestReport`], and [`run_self_test`].
//! - Delegates pixel/geometry/annotation/PNG checks to [`imaging_and_snap`] and
//!   CLI/OCR/pin/QR/recorder contract checks to [`overlay_and_video`].
//!
//! # Non-Responsibilities
//! - Does NOT launch interactive overlays, mutate user screenshots, or assume optional CLI tools
//!   (`zbarimg`, `ffmpeg`) are installed.

mod imaging_and_snap;
mod overlay_and_video;

use serde::Serialize;

use crate::error::CaptureError;

use imaging_and_snap::{
    check_annotations_and_redaction, check_magnetic_snap, check_png_round_trip,
    check_screencopy_math,
};
use overlay_and_video::{
    check_cli_and_ocr, check_native_recorder, check_pin_sticker, check_qr_scanner,
};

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
        (
            "vector_annotations_redaction_undo_redo",
            check_annotations_and_redaction,
        ),
        ("png_round_trip_and_atomic_save", check_png_round_trip),
        ("cli_parser_and_ocr_lang_resolver", check_cli_and_ocr),
        ("pin_sticker_bounds_and_css_flatten", check_pin_sticker),
        ("qr_wifi_parser_and_missing_tool_fallback", check_qr_scanner),
        (
            "native_recorder_encoder_and_portal_contract",
            check_native_recorder,
        ),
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
