//! Omni-Ray right-pane preview builder for text `Clipboard` items and local transforms.
//!
//! ## What This Module Owns
//! - [`render_clipboard_text_section`]: bounded payload sampling (16 KiB preview / 32 KiB sync
//!   fetch cap), line-count stats label, inline OKLCH color swatch detection, scrollable
//!   NUL-sanitized code preview, and Copy Plain / Format JSON / Open Link action buttons.
//! - Pure helpers [`format_clipboard_stats_text`], [`sample_clipboard_payload`], and
//!   [`sanitize_code_preview`].
//!
//! ## What This Module Does NOT Own
//! - Clipboard metadata header, image decoding, OCR button, or paste/pin footer
//!   (`clipboard_media`).
//! - Transform algorithms or detached URL spawning (`super::super::super::clipboard_ops`).
//! - OKLCH color swatch widget construction (`super::super::color_swatches`).
//!
//! ## Safety & Isolation Boundaries
//! - Zero `.unwrap()`/`.expect()` and zero `unsafe`.
//! - Embedded NUL bytes are stripped and preview text is capped to `MAX_CODE_PREVIEW_CHARS`.
//! - External link opening is strictly gated by `extract_safe_http_url` (`http://`/`https://`).

use std::borrow::Cow;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{ShellSurface, SurfaceAction, UiLocale};
use niridesk_sys::{ClipboardSummary, StateStore, eval_omni_expression};
use tokio::sync::mpsc::UnboundedSender;

use super::super::super::clipboard_ops::{
    extract_safe_http_url, format_json_pretty, open_http_url_detached, transform_to_plain_text,
};
use super::super::super::sanitize::is_bidi_format_char;
use super::super::color_swatches::build_color_swatch_widget;
use super::super::listbox_and_icons::MAX_CODE_PREVIEW_CHARS;
use crate::state::UiEvent;

/// Bounded byte cap for clipboard text preview sampling.
pub(super) const MAX_CLIPBOARD_PREVIEW_BYTES: usize = 16 * 1024;

/// Sample at most [`MAX_CLIPBOARD_PREVIEW_BYTES`] from `raw_bytes` for preview.
///
/// Truncation MUST compare `raw_bytes.len()` against the pre-lossy `sample_slice.len()`
/// rather than `lossy.len()`: invalid UTF-8 bytes expand up to 3x into `U+FFFD` during
/// [`String::from_utf8_lossy`], which would otherwise exceed `raw_bytes.len()` and silently
/// suppress the `"+"` truncation indicator.
pub(super) fn sample_clipboard_payload(raw_bytes: &[u8]) -> (Cow<'_, str>, bool) {
    let sample_slice = &raw_bytes[..raw_bytes.len().min(MAX_CLIPBOARD_PREVIEW_BYTES)];
    let truncated = raw_bytes.len() > sample_slice.len();
    (String::from_utf8_lossy(sample_slice), truncated)
}

/// Format localized line-count stats for a sampled clipboard text payload.
pub(super) fn format_clipboard_stats_text(
    sampled_lines: usize,
    truncated: bool,
    locale: UiLocale,
) -> String {
    let line_suffix = if truncated { "+" } else { "" };
    match locale {
        UiLocale::ZhCn => format!("共 {sampled_lines}{line_suffix} 行"),
        UiLocale::EnUs if sampled_lines == 1 && !truncated => "1 line".to_string(),
        UiLocale::EnUs => format!("{sampled_lines}{line_suffix} lines"),
    }
}

/// Strip canonical 17 Unicode Bidi/format chars and dangerous control chars (keeping `\n`/`\t`),
/// bounding clipboard preview length to `MAX_CODE_PREVIEW_CHARS`.
pub(super) fn sanitize_code_preview(lossy: &str) -> String {
    lossy
        .chars()
        .filter(|&c| !is_bidi_format_char(c) && (!c.is_control() || c == '\n' || c == '\t'))
        .take(MAX_CODE_PREVIEW_CHARS)
        .collect()
}

/// Append text clipboard stats, optional color swatch, and scrollable preview, returning the
/// optional horizontal transform action row (Copy Plain / Format JSON / Open Link).
pub(super) fn render_clipboard_text_section(
    preview_box: &gtk4::Box,
    clip: &ClipboardSummary,
    store: Option<&StateStore>,
    loaded_payload: Option<&[u8]>,
    locale: UiLocale,
    tx: &UnboundedSender<UiEvent>,
) -> Option<gtk4::Box> {
    let fetched_owned: Option<Vec<u8>> =
        if loaded_payload.is_some() || clip.payload_len > 32 * 1024 {
            None
        } else {
            store.and_then(|s| s.get_clipboard_payload(clip.id).ok().flatten())
        };
    let bytes_opt = loaded_payload.or(fetched_owned.as_deref());
    let (lossy, truncated): (Cow<'_, str>, bool) = if let Some(raw_bytes) = bytes_opt {
        sample_clipboard_payload(raw_bytes)
    } else {
        if clip.payload_len > 512 {
            let _ = tx.send(UiEvent::LoadClipboardPreview(clip.id));
        }
        let preview = clip.text_preview.as_deref().unwrap_or("");
        (Cow::Borrowed(preview), clip.payload_len > preview.len())
    };
    let full_text_for_transform: Cow<'_, str> = if let Some(raw_bytes) = bytes_opt {
        String::from_utf8_lossy(raw_bytes)
    } else {
        Cow::Borrowed(lossy.as_ref())
    };
    let sampled_lines = lossy.as_bytes().iter().filter(|&&b| b == b'\n').count() + 1;
    let stats_txt = format_clipboard_stats_text(sampled_lines, truncated, locale);
    let stats = gtk4::Label::new(Some(&stats_txt));
    stats.add_css_class("nd-tabular");
    stats.add_css_class("nd-caption");
    stats.set_halign(gtk4::Align::Start);
    preview_box.append(&stats);

    let clean_trim = lossy.trim();
    if clean_trim.len() <= 32
        && let Some(eval) = eval_omni_expression(clean_trim)
        && let Some(ref sw) = eval.color
    {
        let sw_sub = match locale {
            UiLocale::ZhCn => {
                format!("sRGB {}, {}, {} · OKLCH 色彩预览", sw.r, sw.g, sw.b)
            }
            UiLocale::EnUs => eval.subtitle.clone(),
        };
        preview_box.append(&build_color_swatch_widget(sw, &sw_sub, locale, tx));
    }

    let sanitized_code = sanitize_code_preview(&lossy);

    let scroller = gtk4::ScrolledWindow::new();
    scroller.set_vexpand(true);
    let code_lbl = gtk4::Label::new(Some(&sanitized_code));
    code_lbl.add_css_class("nd-code-preview");
    code_lbl.add_css_class("nd-user-content");
    code_lbl.set_xalign(0.0);
    code_lbl.set_yalign(0.0);
    code_lbl.set_wrap(true);
    code_lbl.set_wrap_mode(pango::WrapMode::WordChar);
    scroller.set_child(Some(&code_lbl));
    preview_box.append(&scroller);

    if full_text_for_transform.trim().is_empty() {
        return None;
    }

    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);

    // Compute bounded JSON & URL predicates BEFORE moving `full_text_for_transform`.
    let maybe_pretty_json = format_json_pretty(&full_text_for_transform);
    let maybe_safe_url = extract_safe_http_url(&full_text_for_transform);

    // 1. Copy Plain (strip basic HTML tags, collapse whitespace lazily on click)
    let plain_btn = gtk4::Button::with_label(tr(locale, "复制纯文本", "Copy Plain"));
    plain_btn.add_css_class("nd-action-btn");
    plain_btn.set_hexpand(true);
    plain_btn.set_focus_on_click(false);
    plain_btn.set_cursor_from_name(Some("pointer"));
    let plain_tip = tr(
        locale,
        "移除网页标签与多余空白后复制",
        "Strip basic tags, collapse whitespace, and copy",
    );
    plain_btn.set_tooltip_text(Some(plain_tip));
    plain_btn.update_property(&[gtk4::accessible::Property::Label(plain_tip)]);
    let raw_for_plain = full_text_for_transform.into_owned();
    let plain_toast = tr(locale, "已复制纯文本", "Copied plain text").to_string();
    let tx_plain = tx.clone();
    plain_btn.connect_clicked(move |_| {
        let plain_out = transform_to_plain_text(&raw_for_plain);
        let _ = tx_plain.send(UiEvent::CopyPlainText {
            text: plain_out,
            toast_label: Some(plain_toast.clone()),
        });
    });
    row.append(&plain_btn);

    // 2. Format JSON (only when payload is valid JSON)
    if let Some(pretty_json) = maybe_pretty_json {
        let json_btn = gtk4::Button::with_label(tr(locale, "格式化文本", "Format JSON"));
        json_btn.add_css_class("nd-action-btn");
        json_btn.set_hexpand(true);
        json_btn.set_focus_on_click(false);
        json_btn.set_cursor_from_name(Some("pointer"));
        let json_tip = tr(
            locale,
            "美化缩进并复制结构化数据",
            "Pretty-print JSON and copy",
        );
        json_btn.set_tooltip_text(Some(json_tip));
        json_btn.update_property(&[gtk4::accessible::Property::Label(json_tip)]);
        let json_toast = tr(locale, "已复制格式化结果", "Copied formatted JSON").to_string();
        let tx_json = tx.clone();
        json_btn.connect_clicked(move |_| {
            let _ = tx_json.send(UiEvent::CopyPlainText {
                text: pretty_json.clone(),
                toast_label: Some(json_toast.clone()),
            });
        });
        row.append(&json_btn);
    }

    // 3. Open Link (strictly http:// or https:// ONLY)
    if let Some(safe_url) = maybe_safe_url {
        let open_btn = gtk4::Button::with_label(tr(locale, "打开链接", "Open Link"));
        open_btn.add_css_class("nd-action-btn");
        open_btn.set_hexpand(true);
        open_btn.set_focus_on_click(false);
        open_btn.set_cursor_from_name(Some("pointer"));
        let open_tip = tr(
            locale,
            "使用默认浏览器安全打开网页链接",
            "Open HTTP/HTTPS link safely in default browser",
        );
        open_btn.set_tooltip_text(Some(open_tip));
        open_btn.update_property(&[gtk4::accessible::Property::Label(open_tip)]);
        let tx_open = tx.clone();
        open_btn.connect_clicked(move |_| {
            let _ = tx_open.send(UiEvent::Surface {
                surface: ShellSurface::Launcher,
                action: SurfaceAction::Close,
            });
            open_http_url_detached(safe_url.clone());
        });
        row.append(&open_btn);
    }

    Some(row)
}
