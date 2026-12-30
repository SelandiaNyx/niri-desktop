//! Pure single-language toast formatters and copy enumeration for QR/barcode scanning.
//!
//! - **What this file owns**: [`format_qr_result_toast`], [`format_qr_error_toast`], and
//!   [`collect_qr_ui_copy`] for automated single-language copy auditing.
//! - **What this file does NOT own**: Payload parsing (`payload.rs`) or subprocess scanning
//!   (`runner.rs`).
//! - **Safety boundaries**: Relies on sanitized `QrPayload::summary` output and keeps `zh_CN`
//!   and `en_US` strings strictly separated.

use niridesk_design::{UiLocale, tr};

use crate::error::CaptureError;

use super::payload::{QrPayload, QrScanResult, WifiPayload};

/// Format a pure single-language toast describing a completed QR scan.
pub fn format_qr_result_toast(locale: UiLocale, result: &QrScanResult) -> String {
    format_qr_receipt(locale, result, true)
}

/// Avoid showing the payload over an unrelated window or reporting a disabled
/// clipboard as broken when the user deliberately opted out.
pub(crate) fn format_qr_receipt(
    locale: UiLocale,
    result: &QrScanResult,
    copy_text: bool,
) -> String {
    if !copy_text && result.primary().is_some() {
        return tr(
            locale,
            "已识别条码，未自动复制",
            "Code recognized. Automatic copying is off.",
        )
        .into();
    }
    let Some(primary) = result.primary() else {
        return tr(
            locale,
            "未检测到二维码或条形码",
            "No QR code or barcode detected",
        )
        .to_string();
    };
    let summary = primary.summary(locale);
    let extra = result.payloads.len().saturating_sub(1);
    let extra_suffix = if extra > 0 {
        match locale {
            UiLocale::ZhCn => format!("（另 {extra} 项）"),
            UiLocale::EnUs => format!(" (+{extra} more)"),
        }
    } else {
        String::new()
    };

    if result.copied_to_clipboard {
        match (locale, primary) {
            (UiLocale::ZhCn, QrPayload::Wifi(w)) if w.copyable_password().is_some() => {
                format!("已复制密码 · {summary}{extra_suffix}")
            }
            (UiLocale::ZhCn, _) => format!("已复制 · {summary}{extra_suffix}"),
            (UiLocale::EnUs, QrPayload::Wifi(w)) if w.copyable_password().is_some() => {
                format!("Password copied — {summary}{extra_suffix}")
            }
            (UiLocale::EnUs, _) => format!("Copied — {summary}{extra_suffix}"),
        }
    } else {
        match locale {
            UiLocale::ZhCn => format!("已识别（剪贴板不可用）· {summary}{extra_suffix}"),
            UiLocale::EnUs => format!("Detected (clipboard unavailable) — {summary}{extra_suffix}"),
        }
    }
}

/// Format a pure single-language toast describing a QR scan error.
pub fn format_qr_error_toast(locale: UiLocale, err: &CaptureError) -> String {
    match locale {
        UiLocale::ZhCn => match err {
            CaptureError::MissingTool(_) => "未检测到扫码组件，请先安装后重试".to_string(),
            CaptureError::CommandFailed(_) => "二维码扫描超时或解析失败".to_string(),
            CaptureError::Io(_) => "扫码读写异常，请稍后重试".to_string(),
            _ => "二维码扫描失败，请重试".to_string(),
        },
        UiLocale::EnUs => match err {
            CaptureError::MissingTool(tool) => {
                format!("QR scanner unavailable ({tool} not installed)")
            }
            CaptureError::CommandFailed(_) => "QR scan timed out or failed".to_string(),
            CaptureError::Io(_) => "QR scan I/O error; please retry".to_string(),
            _ => format!("QR scan failed: {err}"),
        },
    }
}

/// Enumerate user-facing QR UI strings for automated single-language copy validation.
pub fn collect_qr_ui_copy(locale: UiLocale) -> Vec<String> {
    let wifi = QrScanResult {
        raw: "WIFI:T:WPA;S:客厅网络;P:12345678;;".into(),
        payloads: vec![QrPayload::Wifi(WifiPayload {
            auth: "WPA".into(),
            ssid: tr(locale, "客厅网络", "HomeNet").to_string(),
            password: Some("12345678".into()),
            hidden: false,
        })],
        copied_to_clipboard: true,
    };
    let url = QrScanResult {
        raw: "https://example.org".into(),
        payloads: vec![QrPayload::Url("https://example.org".into())],
        copied_to_clipboard: true,
    };
    let text = QrScanResult {
        raw: "123456".into(),
        payloads: vec![QrPayload::Text("123456".into())],
        copied_to_clipboard: false,
    };

    let url_toast = format_qr_result_toast(locale, &url);
    let url_chrome = url_toast
        .replace("https://example.org", "")
        .trim()
        .to_string();

    vec![
        format_qr_result_toast(locale, &QrScanResult::empty()),
        format_qr_result_toast(locale, &wifi),
        url_chrome,
        format_qr_result_toast(locale, &text),
        format_qr_error_toast(locale, &CaptureError::MissingTool("zbarimg".into())),
        format_qr_error_toast(locale, &CaptureError::CommandFailed("timeout".into())),
        format_qr_error_toast(locale, &CaptureError::Io(std::io::Error::other("io"))),
        wifi.payloads[0].summary(locale),
        match &wifi.payloads[0] {
            QrPayload::Wifi(w) => w.readable_card(locale),
            _ => String::new(),
        },
    ]
}
