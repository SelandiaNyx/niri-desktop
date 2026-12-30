//! Human output for the capture binary. Generated messages are translated
//! here. Text found in screenshots, codes, filenames and driver names is
//! untrusted. Machine consumers can request the lossless JSON contract.
//! Raw subprocess diagnostics never become terminal controls or clipboard data.

mod help;
pub(super) use help::help;

use niridesk_capture::{
    CaptureError, RecordCheckReport, SelfTestReport, is_bidi_or_invisible_format,
};
use niridesk_design::{UiLocale, tr};
use std::{
    io::{self, Write},
    path::Path,
    process::ExitCode,
};

pub(super) fn json(out: &mut impl Write, value: &impl serde::Serialize) -> io::Result<()> {
    // Serialize first so a malformed path cannot leave a partial success
    // object on the supervised channel. A closed receiver fails quietly.
    out.write_all(&serde_json::to_vec_pretty(value)?)?;
    writeln!(out)
}

pub(super) fn plain(text: &str, multiline: bool) -> String {
    let mut safe = String::with_capacity(text.len());
    for c in text.chars() {
        if (c.is_control() && !(multiline && matches!(c, '\n' | '\t')))
            || is_bidi_or_invisible_format(c)
            || matches!(c, '\u{2028}' | '\u{2029}')
        {
            safe.extend(c.escape_unicode());
        } else {
            safe.push(c);
        }
    }
    safe
}

pub(super) fn path(out: &mut impl Write, path: &Path) -> io::Result<()> {
    writeln!(out, "{}", plain(&path.to_string_lossy(), false))
}

/// A decoded Wi-Fi QR can be a password, even when its source was an
/// innocuous-looking screenshot. A terminal or a launcher log is permanent.
/// Keep the explicit JSON channel unchanged for the Studio result viewer.
pub(super) fn capture(
    out: &mut impl Write,
    l: UiLocale,
    value: &niridesk_capture::CaptureResult,
) -> io::Result<()> {
    if let Some(saved) = &value.saved_path {
        path(out, saved)?;
    }
    if let Some(text) = value.ocr_text.as_deref().filter(|t| !t.is_empty()) {
        writeln!(out, "{}", plain(text, true))?;
    }
    if let Some(text) = value.qr_text.as_deref().filter(|t| !t.is_empty()) {
        if value.qr_kind.as_deref() == Some("wifi")
            || text
                .trim_start()
                .get(..5)
                .is_some_and(|s| s.eq_ignore_ascii_case("WIFI:"))
        {
            let info = if value.copied_qr_text {
                tr(
                    l,
                    "已复制无线网络信息，终端中隐藏内容。",
                    "Wi-Fi details copied. The terminal output is hidden.",
                )
            } else {
                tr(
                    l,
                    "已识别无线网络信息，终端中隐藏内容。",
                    "Wi-Fi details detected. The terminal output is hidden.",
                )
            };
            writeln!(out, "{info}")?;
        } else {
            writeln!(out, "{}", plain(text, true))?;
        }
    }
    Ok(())
}

pub(super) fn diagnostic(l: UiLocale, err: &CaptureError) -> String {
    use CaptureError::*;
    let reason = match err {
        Cancelled => tr(l, "操作已取消。", "Cancelled."),
        Cli(detail) if detail == "invalid UTF-8" => tr(
            l,
            "参数或路径包含无效字符。",
            "An argument or path is not valid UTF-8.",
        ),
        Cli(detail) if detail.contains(".mp4") => {
            tr(l, "请指定新的 .mp4 文件名。", "Choose a new .mp4 filename.")
        }
        Cli(detail) if detail.contains("recording source") => tr(
            l,
            "一次只能选择一个录制来源。",
            "Choose one recording source.",
        ),
        Cli(_) => tr(
            l,
            "参数无效，请检查下方用法。",
            "Invalid arguments. Check the usage below.",
        ),
        MissingTool(name) => {
            let tool = plain(name, false);
            return format!(
                "{} {}",
                tr(l, "缺少可选工具", "Missing optional tool"),
                tool
            );
        }
        Io(e) if e.kind() == io::ErrorKind::AlreadyExists => tr(
            l,
            "文件已存在，请更换文件名。",
            "The file exists. Choose a new name.",
        ),
        Io(e) if e.kind() == io::ErrorKind::PermissionDenied => tr(
            l,
            "无法访问该路径，请检查目录权限。",
            "Access denied. Check the directory permissions.",
        ),
        Io(e) if e.kind() == io::ErrorKind::StorageFull => {
            tr(l, "磁盘空间不足。", "The disk is full.")
        }
        Io(e) if e.kind() == io::ErrorKind::TimedOut => tr(
            l,
            "操作超时，请重试。",
            "The operation timed out. Try again.",
        ),
        Io(_) => tr(
            l,
            "无法完成文件读写或启动所需工具。",
            "Could not complete file access or start a required tool.",
        ),
        Screencopy(_) => tr(
            l,
            "无法读取屏幕，请检查显示器连接和取屏权限。",
            "Check the display connection and screen capture permission.",
        ),
        Cairo(_) | CairoBorrow(_) | CairoIo(_) | Image(_) => tr(
            l,
            "无法处理图片，请检查文件和尺寸。",
            "Could not process the image. Check its format and dimensions.",
        ),
        Json(_) => tr(l, "无法生成结果。", "Could not serialize the result."),
        WindowPickTimeout => tr(
            l,
            "选择已超时。如仍在选择窗口，请按退出键。",
            "Selection timed out. Press Escape if the picker is still open.",
        ),
        WindowUnavailable => tr(
            l,
            "窗口已关闭、受保护，或当前桌面无法单独截取这个窗口。",
            "The window closed, is protected, or cannot be captured on this desktop.",
        ),
        WindowCopyRequired => tr(
            l,
            "当前桌面不支持只保存窗口截图。已取消，剪贴板未更改。",
            "This desktop requires a clipboard copy to capture a window. Nothing was copied.",
        ),
        NoFocusedWindow => tr(
            l,
            "请先选中要截图的窗口。",
            "Focus a window before taking the screenshot.",
        ),
        NoDisplay => tr(l, "请在图形会话中操作。", "Open a desktop session first."),
        SelfTest(_) => tr(
            l,
            "截图与录屏自检失败。",
            "Screenshot and recording checks failed.",
        ),
        CommandFailed(s)
            if s.contains("portal") || s.contains("authorized") || s.contains("PipeWire") =>
        {
            tr(
                l,
                "所选共享来源不可用，请重新授权。",
                "The selected source is unavailable. Grant access again.",
            )
        }
        CommandFailed(s) if s.contains("single available display") => tr(
            l,
            "请指定一台已连接的显示器。",
            "Select a single connected display.",
        ),
        CommandFailed(s)
            if s.contains("encoder") || s.contains("ffmpeg") || s.contains("FFmpeg") =>
        {
            tr(
                l,
                "录制编码失败，请检查音频来源和视频编码设置。",
                "Encoding failed. Check the audio sources and video codec.",
            )
        }
        CommandFailed(_) => tr(
            l,
            "所需工具未能完成操作。",
            "A required tool could not complete the operation.",
        ),
    };
    reason.to_owned()
}

pub(super) fn failure(l: UiLocale, err: &CaptureError) -> io::Result<ExitCode> {
    if !matches!(err, CaptureError::Cancelled) {
        writeln!(io::stderr().lock(), "{}", diagnostic(l, err))?;
    }
    // Preserve the conventional timeout exit status for the controller.
    // A non-empty localized diagnostic is never parsed as a reply.
    Ok(if matches!(err, CaptureError::WindowPickTimeout) {
        ExitCode::from(124)
    } else {
        ExitCode::FAILURE
    })
}

pub(super) fn capabilities(
    out: &mut impl Write,
    l: UiLocale,
    r: &RecordCheckReport,
) -> io::Result<()> {
    let yes = tr(l, "可用", "available");
    let no = tr(l, "不可用", "unavailable");
    let state = |v| if v { yes } else { no };
    writeln!(out, "FFmpeg   {}", state(r.ffmpeg_available))?;
    let candidate = if r.encoder_available {
        plain(&r.ffmpeg_encoder, false)
    } else {
        no.into()
    };
    writeln!(
        out,
        "{}   {candidate}",
        tr(l, "候选编码器", "Candidate encoder")
    )?;
    if let Some(driver) = &r.driver {
        writeln!(
            out,
            "{}   {}",
            tr(l, "驱动", "Driver"),
            plain(driver, false)
        )?;
    }
    if let Some(node) = &r.render_node {
        write!(out, "{}   ", tr(l, "渲染设备", "Render node"))?;
        path(out, node)?;
    }
    writeln!(
        out,
        "{}   {}",
        tr(l, "系统选择器", "System picker"),
        state(r.portal_recording_available)
    )?;
    writeln!(
        out,
        "{}   {}",
        tr(l, "单窗口共享", "Window sharing"),
        state(r.portal_window_available)
    )?;
    writeln!(
        out,
        "{}",
        tr(
            l,
            "开始录制时才会验证硬件编码。",
            "Hardware encoding is verified when recording starts."
        )
    )
}

pub(super) fn checks(out: &mut impl Write, l: UiLocale, report: &SelfTestReport) -> io::Result<()> {
    writeln!(
        out,
        "{}   {}",
        tr(l, "自检通过", "Self-test passed"),
        report.checks.len()
    )?;
    for item in &report.checks {
        let name = match item.name {
            "screencopy_formats_y_invert_and_dpi" => tr(
                l,
                "像素格式、方向和缩放",
                "Pixel format, orientation and scale",
            ),
            "magnetic_window_snap_solver" => tr(l, "窗口吸附", "Window snapping"),
            "vector_annotations_redaction_undo_redo" => {
                tr(l, "标注、遮挡和撤销", "Annotations, redaction and undo")
            }
            "png_round_trip_and_atomic_save" => {
                tr(l, "图片读写和安全保存", "Image decoding and safe writes")
            }
            "cli_parser_and_ocr_lang_resolver" => tr(
                l,
                "命令参数和识别语言",
                "Arguments and recognition languages",
            ),
            "pin_sticker_bounds_and_css_flatten" => {
                tr(l, "贴图大小和样式", "Pinned image sizing and style")
            }
            "qr_wifi_parser_and_missing_tool_fallback" => {
                tr(l, "二维码和缺少工具时的处理", "QR codes and missing tools")
            }
            "native_recorder_encoder_and_portal_contract" => tr(
                l,
                "录屏编码和共享授权",
                "Video encoding and sharing permissions",
            ),
            _ => tr(l, "附加检查", "Additional check"),
        };
        writeln!(out, "  ✓ {name}")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_terminal_actions_and_lossless_json() {
        let payload = "文\u{1b}]52;c;SGk=\x07\r\n\u{202e}tail";
        let safe = plain(payload, true);
        assert!(safe.contains("\n") && safe.ends_with("tail"));
        assert!(!safe.contains(['\x1b', '\x07', '\r', '\u{202e}']));
        assert!(!plain(payload, false).contains('\n'));
        let mut out = Vec::new();
        json(&mut out, &payload).unwrap();
        assert_eq!(serde_json::from_slice::<String>(&out).unwrap(), payload);
    }
    #[test]
    fn wifi_secret_is_never_printed_by_default() {
        let mut value = niridesk_capture::CaptureResult::cancelled("screen");
        value.cancelled = false;
        for (kind, body) in [
            ("wifi", "example-sensitive"),
            ("text", "  Wifi:P:example-sensitive;;"),
        ] {
            value.qr_text = Some(body.into());
            value.qr_kind = Some(kind.into());
            for l in UiLocale::ALL {
                let mut out = Vec::new();
                capture(&mut out, l, &value).unwrap();
                let message = String::from_utf8(out).unwrap();
                assert!(!message.is_empty() && !message.contains("example-sensitive"));
                let mut data = Vec::new();
                json(&mut data, &value).unwrap();
                assert_eq!(
                    serde_json::from_slice::<serde_json::Value>(&data).unwrap()["qr_text"],
                    body
                );
            }
        }
    }

    #[test]
    fn subprocess_text_is_never_a_diagnostic() {
        for l in UiLocale::ALL {
            assert!(
                !diagnostic(
                    l,
                    &CaptureError::CommandFailed("ffmpeg: \x1b private-path".into())
                )
                .contains("private-path")
            );
            assert!(!diagnostic(l, &CaptureError::MissingTool("a\x1bb".into())).contains('\x1b'));
        }
        assert_eq!(
            diagnostic(UiLocale::EnUs, &CaptureError::Cancelled),
            "Cancelled."
        );
        assert_eq!(
            diagnostic(UiLocale::ZhCn, &CaptureError::Cancelled),
            "操作已取消。"
        );
    }
}
