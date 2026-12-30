//! Runs one interactive region scan through the same sanitized helper as screenshots.
//! A clipboard opt-out is part of the request. Older helpers cannot silently service it.
//! JSON may include login tokens, URLs or Wi-Fi passwords. Keep the payload out of
//! Debug, errors and persistent state and return it exclusively to the requesting UI.

use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use serde::Deserialize;

use crate::cmd_env::SAFE_SYSTEM_PATH;
use crate::polkit::{PkexecError, run_command_output_bounded_async};

use super::ocr_and_color::{OcrOutcome, is_safe_tesseract_lang_spec};
use super::screenshot::{is_niridesk_capture_available, sanitized_niridesk_capture_tokio_command};
use super::{CAPTURE_INTERACTIVE_TIMEOUT, CaptureError};

const HELP_LIMIT: usize = 32 * 1024;
const TEXT_LIMIT: usize = 8 * 1024 * 1024;
const CODE_LIMIT: usize = 64 * 1024;
// Newlines, backslashes and quotes can double a valid OCR stream on JSON encoding.
const REPORT_LIMIT: usize = TEXT_LIMIT * 2 + CODE_LIMIT * 6 + 32 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecognitionMode {
    Text,
    Code,
    Both,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RecognitionSupport {
    pub capture: bool,
    pub text: bool,
    pub code: bool,
}

impl RecognitionSupport {
    /// Worker only. Check the PATH actually handed to the child. An optional
    /// scanner outside this scope cannot be used by the sanitized helper.
    pub fn inspect() -> Self {
        let present = |bin: &str| {
            std::env::split_paths(SAFE_SYSTEM_PATH).any(|dir| {
                dir.join(bin)
                    .metadata()
                    .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            })
        };
        Self {
            capture: is_niridesk_capture_available(),
            text: present("tesseract"),
            code: present("zbarimg"),
        }
    }
}

pub struct ScanResult {
    pub text: Option<String>,
    pub code: Option<String>,
    pub copied_text: bool,
    pub copied_code: bool,
    language: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScanError {
    Cancelled,
    Missing,
    Unsupported,
    InvalidLanguage,
    TimedOut,
    InvalidReceipt,
    Failed,
}

#[derive(Deserialize)]
struct Receipt {
    mode: String,
    cancelled: bool,
    saved_path: Option<String>,
    #[serde(default)]
    copied_image: bool,
    ocr_text: Option<String>,
    ocr_language: Option<String>,
    copied_ocr_text: Option<bool>,
    qr_text: Option<String>,
    copied_qr_text: Option<bool>,
}

fn parse(
    bytes: &[u8],
    success: bool,
    mode: RecognitionMode,
    auto_copy: bool,
) -> Result<ScanResult, ScanError> {
    if bytes.len() > REPORT_LIMIT {
        return Err(ScanError::InvalidReceipt);
    }
    let receipt: Receipt = serde_json::from_slice(bytes).map_err(|_| {
        if success {
            ScanError::InvalidReceipt
        } else {
            ScanError::Failed
        }
    })?;
    if receipt.mode != "region" {
        return Err(ScanError::InvalidReceipt);
    }
    if receipt.cancelled {
        return Err(ScanError::Cancelled);
    }
    if !success {
        return Err(ScanError::Failed);
    }
    let text = receipt.ocr_text.filter(|s| !s.trim().is_empty());
    let code = receipt.qr_text.filter(|s| !s.is_empty());
    let copied_text = receipt.copied_ocr_text.ok_or(ScanError::InvalidReceipt)?;
    let copied_code = receipt.copied_qr_text.ok_or(ScanError::InvalidReceipt)?;
    // One offer covers every non-empty selected result. An explicit opt-out,
    // a different action, a partial offer or a claim without data is inconsistent.
    if receipt.copied_image
        || receipt.saved_path.is_some()
        || text.as_ref().is_some_and(|s| {
            s.len() > TEXT_LIMIT || s.contains('\0') || mode == RecognitionMode::Code
        })
        || code.as_ref().is_some_and(|s| {
            s.len() > CODE_LIMIT || s.contains('\0') || mode == RecognitionMode::Text
        })
        || ((copied_text || copied_code)
            && (!auto_copy || copied_text != text.is_some() || copied_code != code.is_some()))
    {
        return Err(ScanError::InvalidReceipt);
    }
    Ok(ScanResult {
        text,
        code,
        copied_text,
        copied_code,
        language: receipt
            .ocr_language
            .filter(|s| is_safe_tesseract_lang_spec(s)),
    })
}

fn arguments(
    mode: RecognitionMode,
    lang: Option<&str>,
    auto_copy: bool,
) -> Result<Vec<&str>, ScanError> {
    let mut args = vec!["region"];
    if mode != RecognitionMode::Code {
        args.push("--ocr");
        if let Some(lang) = lang.map(str::trim).filter(|s| !s.is_empty()) {
            if !is_safe_tesseract_lang_spec(lang) {
                return Err(ScanError::InvalidLanguage);
            }
            args.extend(["--lang", lang]);
        }
    }
    if mode != RecognitionMode::Text {
        args.push("--qr");
    }
    if !auto_copy {
        args.push("--no-copy-text");
    }
    args.push("--json");
    Ok(args)
}

fn transport_error(e: PkexecError) -> ScanError {
    match e {
        PkexecError::TimedOut { .. } => ScanError::TimedOut,
        PkexecError::Io(e) if e.kind() == std::io::ErrorKind::NotFound => ScanError::Missing,
        _ => ScanError::Failed,
    }
}

fn advertises_opt_out(bytes: &[u8]) -> bool {
    bytes.len() <= HELP_LIMIT
        && bytes
            .split(u8::is_ascii_whitespace)
            .any(|s| matches!(s, b"--no-copy-text" | b"[--no-copy-text]"))
}

/// Exactly one selection. Checking help is read-only. The actual invocation
/// carries the opt-out even after a successful check, so an intervening
/// downgrade to a strict older parser also fails before capturing.
pub async fn run_screen_scan(
    mode: RecognitionMode,
    preferred_lang: Option<&str>,
    auto_copy: bool,
) -> Result<ScanResult, ScanError> {
    let args = arguments(mode, preferred_lang, auto_copy)?;
    let command = || {
        sanitized_niridesk_capture_tokio_command().map_err(|err| match err {
            CaptureError::MissingTool(_) => ScanError::Missing,
            _ => ScanError::Failed,
        })
    };
    let mut cmd = command()?;
    if !auto_copy || mode == RecognitionMode::Both {
        let mut help = command()?;
        if help.as_std().get_program() != cmd.as_std().get_program() {
            return Err(ScanError::Unsupported);
        }
        help.arg("--help");
        let probe = run_command_output_bounded_async(
            help,
            Duration::from_secs(2),
            HELP_LIMIT + 1,
            "capture help",
        )
        .await
        .map_err(transport_error)?;
        if !probe.status.success() || !advertises_opt_out(&probe.stdout) {
            return Err(ScanError::Unsupported);
        }
    }
    cmd.args(args);
    let out = run_command_output_bounded_async(
        cmd,
        CAPTURE_INTERACTIVE_TIMEOUT,
        REPORT_LIMIT + 1,
        "region recognition",
    )
    .await
    .map_err(transport_error)?;
    parse(&out.stdout, out.status.success(), mode, auto_copy)
}

pub(super) async fn no_copy_ocr(preferred: Option<&str>) -> Result<OcrOutcome, CaptureError> {
    let result = run_screen_scan(RecognitionMode::Text, preferred, false)
        .await
        .map_err(|e| match e {
            ScanError::Cancelled => CaptureError::Cancelled,
            ScanError::Missing => CaptureError::MissingTool("niridesk-capture".into()),
            ScanError::Unsupported => {
                CaptureError::CommandFailed("capture helper lacks --no-copy-text".into())
            }
            _ => CaptureError::CommandFailed("region OCR failed".into()),
        })?;
    Ok(OcrOutcome {
        text: result.text.unwrap_or_default(),
        language_used: result
            .language
            .unwrap_or_else(|| preferred.unwrap_or("eng").to_owned()),
        copied_to_clipboard: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combined_scan_is_one_request_without_an_image_copy() {
        use RecognitionMode::*;
        assert_eq!(
            arguments(Both, Some("eng"), false).unwrap(),
            [
                "region",
                "--ocr",
                "--lang",
                "eng",
                "--qr",
                "--no-copy-text",
                "--json"
            ]
        );
        assert_eq!(
            arguments(Text, None, true).unwrap(),
            ["region", "--ocr", "--json"]
        );
        assert_eq!(
            arguments(Code, Some("eng"), false).unwrap(),
            ["region", "--qr", "--no-copy-text", "--json"]
        );
        assert_eq!(
            arguments(Both, Some("--copy"), false),
            Err(ScanError::InvalidLanguage)
        );
        assert!(!advertises_opt_out(
            b"usage: --copy --no-copy-text-optional"
        ));
        assert!(advertises_opt_out(b"usage [--no-copy-text]\n"));
        assert!(advertises_opt_out(b"  --no-copy-text    disabled"));
    }

    #[test]
    fn cancellation_failure_and_unexpected_actions_never_become_success() {
        let mode = RecognitionMode::Both;
        assert!(matches!(
            parse(br#"{"mode":"region","cancelled":true}"#, false, mode, false),
            Err(ScanError::Cancelled)
        ));
        let good = br#"{"mode":"region","cancelled":false,"ocr_text":"example","qr_text":"<b>https://example.invalid</b>","copied_ocr_text":true,"copied_qr_text":true}"#;
        assert!(matches!(
            parse(good, true, mode, false),
            Err(ScanError::InvalidReceipt)
        ));
        assert!(matches!(
            parse(good, true, RecognitionMode::Text, true),
            Err(ScanError::InvalidReceipt)
        ));
        assert!(matches!(
            parse(good, false, mode, true),
            Err(ScanError::Failed)
        ));
        let good = parse(good, true, mode, true).unwrap();
        assert_eq!(good.code.as_deref(), Some("<b>https://example.invalid</b>"));
        assert!(good.copied_text && good.copied_code);
        for bad in [
            r#"{"mode":"region","cancelled":false,"ocr_text":"x","qr_text":"y","copied_ocr_text":true,"copied_qr_text":false}"#,
            r#"{"mode":"region","cancelled":false,"copied_ocr_text":false,"copied_qr_text":true}"#,
            r#"{"mode":"region","cancelled":false,"copied_ocr_text":false,"copied_qr_text":false,"copied_image":true}"#,
            r#"{"mode":"region","cancelled":false,"ocr_text":"\u0000","copied_ocr_text":false,"copied_qr_text":false}"#,
            r#"{"mode":"region","cancelled":false,"copied_ocr_text":false}"#,
        ] {
            assert!(matches!(
                parse(bad.as_bytes(), true, mode, true),
                Err(ScanError::InvalidReceipt)
            ));
        }
    }
}
