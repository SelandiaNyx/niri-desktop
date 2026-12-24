//! Omni-Ray right-pane rich preview builders for `App`, `Clipboard` (image OCR, code,
//! plain-text, JSON pretty-print, safe HTTP link), and `Window` items.
//!
//! - **Owns**: `render_app_preview`, `render_clipboard_preview`, `render_window_preview`, and
//!   `append_image_preview_widgets`.
//! - **Does NOT own**: Tool/command/utility previews (`preview_items_tools`), left-pane row
//!   construction (`listbox_and_icons`), or OKLCH color swatch drawing (`color_swatches`).

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{ShellSurface, SurfaceAction, UiLocale};
use niridesk_sys::{
    ClipboardSummary, DesktopAppEntry, GpuLaunchMode, NiriWindow, StateStore, eval_omni_expression,
};
use tokio::sync::mpsc::UnboundedSender;

use super::super::clipboard_ops::{
    extract_safe_http_url, format_json_pretty, open_http_url_detached, transform_to_plain_text,
};
use super::super::query_engine::{BoundedIconCache, TextureLruCache};
use super::color_swatches::build_color_swatch_widget;
use super::listbox_and_icons::{
    MAX_CODE_PREVIEW_CHARS, OmniPreviewCtx, action_footer, make_omni_icon_image,
};
use crate::state::{UiEvent, format_bytes_human};

pub(super) fn render_app_preview(
    preview_box: &gtk4::Box,
    app: &DesktopAppEntry,
    locale: UiLocale,
    app_icons: &BoundedIconCache<gdk4::Texture>,
    tx: &UnboundedSender<UiEvent>,
) {
    let locale_code = locale.as_code();
    let hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let icon = make_omni_icon_image(
        app.icon
            .as_deref()
            .unwrap_or("application-x-executable-symbolic"),
        36,
        app_icons,
    );
    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    let title = gtk4::Label::new(Some(app.localized_name(locale_code)));
    title.add_css_class("nd-headline");
    title.set_halign(gtk4::Align::Start);
    title.set_ellipsize(pango::EllipsizeMode::End);
    let sub = gtk4::Label::new(Some(&app.desktop_id));
    sub.add_css_class("nd-overline");
    sub.set_halign(gtk4::Align::Start);
    col.append(&title);
    col.append(&sub);
    hdr.append(&icon);
    hdr.append(&col);
    preview_box.append(&hdr);

    if let Some(desc) = app.localized_comment(locale_code) {
        let d_lbl = gtk4::Label::new(Some(desc));
        d_lbl.add_css_class("nd-caption");
        d_lbl.set_wrap(true);
        d_lbl.set_halign(gtk4::Align::Start);
        preview_box.append(&d_lbl);
    }

    let exec_prefix = tr(locale, "启动命令：", "Command: ");
    let exec_card = gtk4::Label::new(Some(&format!("{exec_prefix}{}", app.exec_raw)));
    exec_card.add_css_class("nd-code-preview");
    exec_card.set_halign(gtk4::Align::Fill);
    exec_card.set_xalign(0.0);
    exec_card.set_ellipsize(pango::EllipsizeMode::End);
    preview_box.append(&exec_card);

    let spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    spacer.set_vexpand(true);
    preview_box.append(&spacer);

    let launch_btn = gtk4::Button::with_label(tr(
        locale,
        "启动应用 (Enter)",
        "Launch App (Enter)",
    ));
    {
        let app_c = app.clone();
        let tx_c = tx.clone();
        launch_btn.connect_clicked(move |_| {
            let _ = tx_c.send(UiEvent::LaunchDesktopApp {
                app: Box::new(app_c.clone()),
                gpu_mode: GpuLaunchMode::Auto,
            });
        });
    }

    let dgpu_btn =
        gtk4::Button::with_label(tr(locale, "使用独显启动", "Launch on dGPU"));
    {
        let app_c = app.clone();
        let tx_c = tx.clone();
        dgpu_btn.connect_clicked(move |_| {
            let _ = tx_c.send(UiEvent::LaunchDesktopApp {
                app: Box::new(app_c.clone()),
                gpu_mode: GpuLaunchMode::Dgpu,
            });
        });
    }
    preview_box.append(&action_footer(&launch_btn, Some(&dgpu_btn)));
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_clipboard_preview(
    preview_box: &gtk4::Box,
    clip: &ClipboardSummary,
    store: Option<&StateStore>,
    loaded_payload: Option<&[u8]>,
    locale: UiLocale,
    tex_cache: &Rc<RefCell<TextureLruCache>>,
    tx: &UnboundedSender<UiEvent>,
    ctx: &OmniPreviewCtx,
) {
    let pin_suffix = if clip.pinned {
        tr(locale, " · 已置顶", " · Pinned")
    } else {
        ""
    };
    let kind_str = if clip.mime_type.starts_with("image/") {
        tr(locale, "剪贴板图像", "Clipboard Image")
    } else {
        tr(locale, "剪贴板文本", "Clipboard Text")
    };
    let meta_lbl = gtk4::Label::new(Some(&format!(
        "{kind_str} · {}{pin_suffix}",
        format_bytes_human(clip.payload_len)
    )));
    meta_lbl.add_css_class("nd-overline");
    meta_lbl.set_halign(gtk4::Align::Start);
    preview_box.append(&meta_lbl);

    let mut transform_row: Option<gtk4::Box> = None;

    if clip.mime_type.starts_with("image/") {
        let cached = tex_cache.borrow_mut().get(clip.id);
        if let Some(tex) = cached {
            append_image_preview_widgets(preview_box, &tex, locale);
        } else {
            let fetched_owned: Option<Vec<u8>> = if loaded_payload.is_some() {
                None
            } else {
                store.and_then(|s| s.get_clipboard_payload(clip.id).ok().flatten())
            };
            let bytes_opt = loaded_payload.or(fetched_owned.as_deref());
            if let Some(raw_bytes) = bytes_opt {
                let gbytes = glib::Bytes::from(raw_bytes);
                match gdk4::Texture::from_bytes(&gbytes) {
                    Ok(tex) => {
                        tex_cache.borrow_mut().insert(clip.id, tex.clone());
                        append_image_preview_widgets(preview_box, &tex, locale);
                    }
                    Err(_) => {
                        let bad = gtk4::Label::new(Some(tr(
                            locale,
                            "图像头已损坏或截断，原始字节仍可安全复制",
                            "Corrupt or truncated image header; raw bytes remain copyable",
                        )));
                        bad.add_css_class("nd-caption");
                        bad.set_wrap(true);
                        bad.set_vexpand(true);
                        preview_box.append(&bad);
                    }
                }
            } else {
                let _ = tx.send(UiEvent::LoadClipboardPreview(clip.id));
                let loading = gtk4::Label::new(Some(tr(
                    locale,
                    "正在加载图像预览…",
                    "Loading image preview…",
                )));
                loading.add_css_class("nd-caption");
                loading.set_vexpand(true);
                preview_box.append(&loading);
            }
        }

        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let busy = ctx.ocr_busy_clip_id == Some(clip.id);
        let ocr_btn = gtk4::Button::with_label(if busy {
            tr(locale, "正在识别…", "Scanning…")
        } else {
            tr(locale, "提取文字", "Extract Text")
        });
        ocr_btn.add_css_class("nd-action-btn");
        ocr_btn.set_hexpand(true);
        ocr_btn.set_focus_on_click(false);
        ocr_btn.set_sensitive(!busy);
        ocr_btn.set_cursor_from_name(Some(if busy { "progress" } else { "pointer" }));
        let ocr_tip = tr(
            locale,
            "使用本地离线 tesseract 提取图像文字并复制",
            "Extract text offline with local tesseract and copy",
        );
        ocr_btn.set_tooltip_text(Some(ocr_tip));
        ocr_btn.update_property(&[gtk4::accessible::Property::Label(ocr_tip)]);
        let clip_id = clip.id;
        let on_ocr = Rc::clone(&ctx.on_image_ocr);
        ocr_btn.connect_clicked(move |_| {
            on_ocr(clip_id);
        });
        row.append(&ocr_btn);
        transform_row = Some(row);
    } else {
        let fetched_owned: Option<Vec<u8>> =
            if loaded_payload.is_some() || clip.payload_len > 32 * 1024 {
                None
            } else {
                store.and_then(|s| s.get_clipboard_payload(clip.id).ok().flatten())
            };
        let bytes_opt = loaded_payload.or(fetched_owned.as_deref());
        let (lossy, total_len): (std::borrow::Cow<'_, str>, usize) =
            if let Some(raw_bytes) = bytes_opt {
                let sample_slice = &raw_bytes[..raw_bytes.len().min(16 * 1024)];
                (String::from_utf8_lossy(sample_slice), raw_bytes.len())
            } else {
                if clip.payload_len > 512 {
                    let _ = tx.send(UiEvent::LoadClipboardPreview(clip.id));
                }
                (
                    std::borrow::Cow::Borrowed(clip.text_preview.as_deref().unwrap_or("")),
                    clip.payload_len,
                )
            };
        let full_text_for_transform: std::borrow::Cow<'_, str> =
            if let Some(raw_bytes) = bytes_opt {
                String::from_utf8_lossy(raw_bytes)
            } else {
                std::borrow::Cow::Borrowed(lossy.as_ref())
            };
        let sampled_lines = lossy.as_bytes().iter().filter(|&&b| b == b'\n').count() + 1;
        let line_suffix = if total_len > lossy.len() { "+" } else { "" };

        let stats_txt = match locale {
            UiLocale::ZhCn => format!("共 {sampled_lines}{line_suffix} 行"),
            UiLocale::EnUs => format!("{sampled_lines}{line_suffix} lines"),
        };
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

        let sanitized_code: String = lossy
            .chars()
            .filter(|&c| c != '\0')
            .take(MAX_CODE_PREVIEW_CHARS)
            .collect();

        let scroller = gtk4::ScrolledWindow::new();
        scroller.set_vexpand(true);
        let code_lbl = gtk4::Label::new(Some(&sanitized_code));
        code_lbl.add_css_class("nd-code-preview");
        code_lbl.set_xalign(0.0);
        code_lbl.set_yalign(0.0);
        code_lbl.set_wrap(true);
        code_lbl.set_wrap_mode(pango::WrapMode::WordChar);
        scroller.set_child(Some(&code_lbl));
        preview_box.append(&scroller);

        if !full_text_for_transform.trim().is_empty() {
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);

            // Compute bounded JSON & URL predicates BEFORE moving `full_text_for_transform`.
            let maybe_pretty_json = format_json_pretty(&full_text_for_transform);
            let maybe_safe_url = extract_safe_http_url(&full_text_for_transform);

            // 1. Copy Plain (strip basic HTML tags, collapse whitespace lazily on click)
            let plain_btn = gtk4::Button::with_label(tr(
                locale,
                "复制纯文本",
                "Copy Plain",
            ));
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
            let plain_toast = tr(
                locale,
                "已复制纯文本",
                "Copied plain text",
            )
            .to_string();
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
                let json_btn = gtk4::Button::with_label(tr(
                    locale,
                    "格式化文本",
                    "Format JSON",
                ));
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
                let json_toast = tr(
                    locale,
                    "已复制格式化结果",
                    "Copied formatted JSON",
                )
                .to_string();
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
                let open_btn = gtk4::Button::with_label(tr(
                    locale,
                    "打开链接",
                    "Open Link",
                ));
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

            transform_row = Some(row);
        }
    }

    if let Some(tr_row) = transform_row {
        preview_box.append(&tr_row);
    }

    let paste_btn = gtk4::Button::with_label(tr(
        locale,
        "自动粘贴 (Enter)",
        "Auto-Paste (Enter)",
    ));
    {
        let row_id = clip.id;
        let mime = clip.mime_type.clone();
        let tx_c = tx.clone();
        paste_btn.connect_clicked(move |_| {
            let _ = tx_c.send(UiEvent::ActivateClipboardRow {
                row_id,
                mime_type: mime.clone(),
                auto_paste: true,
            });
        });
    }

    let pin_btn = gtk4::Button::with_label(if clip.pinned {
        tr(locale, "取消置顶", "Unpin")
    } else {
        tr(locale, "置顶 (Ctrl+P)", "Pin (Ctrl+P)")
    });
    {
        let row_id = clip.id;
        let next_pin = !clip.pinned;
        let tx_c = tx.clone();
        pin_btn.connect_clicked(move |_| {
            let _ = tx_c.send(UiEvent::TogglePinClipboard {
                row_id,
                pinned: next_pin,
            });
        });
    }
    preview_box.append(&action_footer(&paste_btn, Some(&pin_btn)));
}

pub(super) fn render_window_preview(
    preview_box: &gtk4::Box,
    win: &NiriWindow,
    locale: UiLocale,
    tx: &UnboundedSender<UiEvent>,
) {
    let title = gtk4::Label::new(Some(
        win.title
            .as_deref()
            .unwrap_or(tr(locale, "未命名窗口", "Untitled Window")),
    ));
    title.add_css_class("nd-headline");
    title.set_wrap(true);
    title.set_halign(gtk4::Align::Start);
    preview_box.append(&title);

    let col_pos = win
        .layout
        .pos_in_scrolling_layout
        .map(|[c, r]| match locale {
            UiLocale::ZhCn => format!("第 {c} 列 · 第 {r} 格"),
            UiLocale::EnUs => format!("Column {c} · Tile {r}"),
        })
        .unwrap_or_else(|| tr(locale, "浮动窗口层", "Floating Layer").into());

    let ws_disp = win
        .workspace_id
        .map_or_else(|| "-".to_string(), |id| format!("#{id}"));
    let info_txt = match locale {
        UiLocale::ZhCn => format!(
            "应用标识：{}\nPID：{}\n工作区：{ws_disp}\n空间坐标：{col_pos}\n尺寸：{}px × {}px",
            win.app_id.as_deref().unwrap_or("-"),
            win.pid.map_or_else(|| "-".into(), |p| p.to_string()),
            win.layout.window_size[0],
            win.layout.window_size[1],
        ),
        UiLocale::EnUs => format!(
            "App ID: {}\nPID: {}\nWorkspace: {ws_disp}\nPosition: {col_pos}\nSize: {}px × {}px",
            win.app_id.as_deref().unwrap_or("-"),
            win.pid.map_or_else(|| "-".into(), |p| p.to_string()),
            win.layout.window_size[0],
            win.layout.window_size[1],
        ),
    };
    let info = gtk4::Label::new(Some(&info_txt));
    info.add_css_class("nd-code-preview");
    info.set_xalign(0.0);
    info.set_vexpand(true);
    preview_box.append(&info);

    let spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    spacer.set_vexpand(true);
    preview_box.append(&spacer);

    let focus_btn = gtk4::Button::with_label(tr(
        locale,
        "聚焦此窗口 (Enter)",
        "Focus Window (Enter)",
    ));
    let wid = win.id;
    let tx_c = tx.clone();
    focus_btn.connect_clicked(move |_| {
        let _ = tx_c.send(UiEvent::Surface {
            surface: ShellSurface::Launcher,
            action: SurfaceAction::Close,
        });
        let _ = tx_c.send(UiEvent::FocusWindow(wid));
    });

    let close_win_btn = gtk4::Button::with_label(tr(
        locale,
        "关闭窗口 (Ctrl+W)",
        "Close Window (Ctrl+W)",
    ));
    close_win_btn.add_css_class("destructive");
    let tx_cw = tx.clone();
    close_win_btn.connect_clicked(move |_| {
        let _ = tx_cw.send(UiEvent::CloseWindow(wid));
    });
    preview_box.append(&action_footer(&focus_btn, Some(&close_win_btn)));
}

fn append_image_preview_widgets(preview_box: &gtk4::Box, tex: &gdk4::Texture, locale: UiLocale) {
    let dim_txt = match locale {
        UiLocale::ZhCn => format!("像素尺寸：{}px × {}px", tex.width(), tex.height()),
        UiLocale::EnUs => format!("Dimensions: {}px × {}px", tex.width(), tex.height()),
    };
    let dim_lbl = gtk4::Label::new(Some(&dim_txt));
    dim_lbl.add_css_class("nd-tabular");
    dim_lbl.add_css_class("nd-caption");
    dim_lbl.set_halign(gtk4::Align::Start);
    preview_box.append(&dim_lbl);

    let pic = gtk4::Picture::for_paintable(tex);
    pic.set_content_fit(gtk4::ContentFit::Contain);
    pic.set_can_shrink(true);
    pic.set_vexpand(true);
    preview_box.append(&pic);
}
