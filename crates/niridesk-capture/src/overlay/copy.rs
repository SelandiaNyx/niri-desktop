//! Single-language (`zh_CN` / `en_US`) UI copy formatters and self-test copy collector
//! for the interactive capture overlay and standalone image editor.
//!
//! Strictly pure string functions routed through `niridesk_design::tr`; zero GTK/Cairo calls.

use niridesk_design::{UiLocale, tr};

use crate::annotations::{ANNOTATION_SWATCHES, ToolKind, localized_swatch_label};
use crate::error::CaptureError;
use crate::pin_window::collect_pin_ui_copy;
use crate::qr_scan::collect_qr_ui_copy;
use crate::sanitize::is_bidi_or_invisible_format;

/// Strip the canonical 17 Bidi/invisible format scalars and all Unicode control characters,
/// collapse whitespace runs (including CR/LF/TAB) to a single ASCII space, trim ends, and
/// optionally cap the output to `max_chars` Unicode scalar values without trailing whitespace.
fn sanitize_single_line(raw: &str, max_chars: Option<usize>) -> String {
    let limit = max_chars.unwrap_or(usize::MAX);
    if limit == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(limit));
    let mut pending_space = false;
    let mut count = 0_usize;
    for ch in raw.chars() {
        if is_bidi_or_invisible_format(ch) {
            continue;
        }
        if ch.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        if ch.is_control() {
            continue;
        }
        if pending_space {
            // Avoid emitting a dangling space right at the character cap.
            if count + 1 >= limit {
                break;
            }
            out.push(' ');
            count += 1;
            pending_space = false;
        }
        if count >= limit {
            break;
        }
        out.push(ch);
        count += 1;
    }
    out
}

pub(super) fn edit_window_title(locale: UiLocale, file_name: Option<&str>) -> String {
    let clean = file_name
        .map(|s| sanitize_single_line(s, None))
        .filter(|s| !s.is_empty());
    match (locale, clean) {
        (UiLocale::ZhCn, Some(name)) => format!("NiriDesk 截图编辑 — {name}"),
        (UiLocale::ZhCn, None) => "NiriDesk 截图编辑".to_string(),
        (UiLocale::EnUs, Some(name)) => format!("NiriDesk Capture — {name}"),
        (UiLocale::EnUs, None) => "NiriDesk Capture — Edit".to_string(),
    }
}

pub(super) fn tool_button_tooltip(tool: ToolKind, locale: UiLocale) -> String {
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

pub(super) fn format_ocr_language_label(lang_spec: &str, locale: UiLocale) -> String {
    let clean = sanitize_single_line(lang_spec, Some(64));
    match (locale, clean.as_str()) {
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

pub(super) fn format_ocr_result_toast(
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

pub(super) fn format_ocr_render_error_toast(locale: UiLocale) -> &'static str {
    match locale {
        UiLocale::ZhCn => "OCR 图像渲染失败，请重试",
        UiLocale::EnUs => "OCR image render failed",
    }
}

pub(super) fn format_ocr_error_toast(locale: UiLocale, err: &CaptureError) -> String {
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
            CaptureError::MissingTool(tool) => {
                let clean = sanitize_single_line(tool, Some(64));
                if clean.is_empty() {
                    "Missing required system tool".to_string()
                } else {
                    format!("Missing required tool: {clean}")
                }
            }
            CaptureError::CommandFailed(_) => {
                "OCR recognition failed; check Tesseract language packs".to_string()
            }
            CaptureError::Io(_) => "OCR I/O error; please retry".to_string(),
            CaptureError::Image(_)
            | CaptureError::Cairo(_)
            | CaptureError::CairoBorrow(_)
            | CaptureError::CairoIo(_) => "OCR image render failed".to_string(),
            _ => {
                let detail = sanitize_single_line(&err.to_string(), Some(128));
                if detail.is_empty() {
                    "OCR error".to_string()
                } else {
                    format!("OCR error: {detail}")
                }
            }
        },
    }
}

pub(super) fn selecting_mode_badge(locale: UiLocale, annotate: bool, ocr: bool) -> &'static str {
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

pub(super) fn format_selection_hud_text(
    hovered_label: Option<&str>,
    logical_w: u32,
    logical_h: u32,
    phys_w: u32,
    phys_h: u32,
) -> String {
    let clean_label = hovered_label
        .map(|label| sanitize_single_line(label, Some(28)))
        .filter(|label| !label.is_empty());
    if let Some(title_short) = clean_label {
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

