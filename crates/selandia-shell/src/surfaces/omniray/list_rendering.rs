//! Omni-Ray GTK4 list row builder, `440px` Live Rich Preview Pane, app icon rasterizer, and
//! interactive OKLCH/HEX/RGB/HSL color swatch renderer.
//!
//! ## What This Module Owns
//! - [`populate_omni_listbox`]: builds crisp `nyx-omniray-row` widgets for every [`OmniItem`]
//!   variant (Apps, Clipboard, Windows, Calc, Instant OS Actions, and Deep Studio Settings).
//! - [`render_preview_pane`]: populates the right-hand `440px` live preview card with metadata,
//!   clipboard images/code, color swatches, and primary/secondary action buttons.
//! - [`rasterize_app_icon_texture`] and [`make_omni_icon_image`].
//! - [`format_color_swatch_readouts`], [`format_calc_subtitle_for_locale`], and
//!   [`swatch_foreground_is_light`].
//!
//! ## What This Module Does NOT Own
//! - Fuzzy query scoring & cache data structures (`query_engine.rs`).
//! - Static catalog data (`commands_catalog.rs`).
//! - Layer-Shell window wiring or keyboard controllers (`mod.rs`).

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use gtk4::prelude::*;
use selandia_design::{tr, validate_single_language_copy};
use selandia_ipc::{RailStyle, ShellSurface, SurfaceAction, UiLocale};
use selandia_sys::apps_and_store::SnippetCommand;
use selandia_sys::{
    ColorSwatchInfo, DesktopAppEntry, GpuLaunchMode, OmniEvalResult, StateStore,
    eval_omni_expression,
};
use tokio::sync::mpsc::UnboundedSender;

use super::clipboard_ops::{
    extract_safe_http_url, format_json_pretty, open_http_url_detached, transform_to_plain_text,
};
use super::power_modes::{format_rss_human, open_path_detached};
use super::query_engine::{
    BoundedIconCache, OmniItem, TextureLruCache, format_relative_time, resolve_window_icon,
};
use crate::state::{OmniMode, UiEvent, format_bytes_human};
use crate::surfaces::{clear_box_children, clear_listbox_rows};

/// Lightweight main-loop action callbacks passed into preview footer buttons for local
/// power-mode actions that do not require new `UiEvent` variants in `state.rs`.
#[derive(Clone)]
pub(crate) struct OmniPreviewCtx {
    pub current_rail_style: RailStyle,
    pub sigkill_armed_pid: Option<i32>,
    pub ocr_busy_clip_id: Option<i64>,
    pub on_snippet_copy: Rc<dyn Fn(String, String)>,
    pub on_snippet_cmd: Rc<dyn Fn(SnippetCommand)>,
    pub on_process_signal: Rc<dyn Fn(i32, String, bool)>,
    pub on_image_ocr: Rc<dyn Fn(i64)>,
}

const MAX_CODE_PREVIEW_CHARS: usize = 3072;
const APP_ICON_CACHE_SIZE: i32 = 48;

/// Populate `listbox` with row widgets matching `items` in strict single-language `locale`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn populate_omni_listbox(
    listbox: &gtk4::ListBox,
    items: &[OmniItem],
    desktop_apps: &[DesktopAppEntry],
    app_icons: &BoundedIconCache<gdk4::Texture>,
    locale: UiLocale,
    now_ms: i64,
    sigkill_armed_pid: Option<i32>,
    tx: &UnboundedSender<UiEvent>,
) {
    clear_listbox_rows(listbox);
    let locale_code = locale.as_code();

    for item in items {
        let row = gtk4::ListBoxRow::new();
        row.add_css_class("nyx-omniray-row");
        row.set_cursor_from_name(Some("pointer"));
        let hbox = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);

        let mut user_content_title = false;
        let (icon_name, primary, badge, glyph_override, accent_badge) = match item {
            OmniItem::App(app) => (
                app.icon
                    .as_deref()
                    .unwrap_or("application-x-executable-symbolic"),
                app.localized_name(locale_code).to_string(),
                if app.prefers_dgpu {
                    tr(locale, "独显", "dGPU").to_string()
                } else {
                    String::new()
                },
                None,
                false,
            ),
            OmniItem::Clipboard(clip) => {
                user_content_title = true;
                let label = if clip.mime_type.starts_with("image/") {
                    match (clip.dimensions(), locale) {
                        (Some((w, h)), UiLocale::ZhCn) => {
                            format!("图像 {w}×{h} ({})", format_bytes_human(clip.payload_len))
                        }
                        (Some((w, h)), UiLocale::EnUs) => {
                            format!("Image {w}×{h} ({})", format_bytes_human(clip.payload_len))
                        }
                        (None, UiLocale::ZhCn) => {
                            format!("图像数据 ({})", format_bytes_human(clip.payload_len))
                        }
                        (None, UiLocale::EnUs) => {
                            format!("Image Data ({})", format_bytes_human(clip.payload_len))
                        }
                    }
                } else {
                    let raw_prev = clip.text_preview.as_deref().unwrap_or("");
                    let one_line: String = raw_prev
                        .chars()
                        .map(|c| {
                            if c == '\n' || c == '\r' || c == '\0' {
                                ' '
                            } else {
                                c
                            }
                        })
                        .take(44)
                        .collect();
                    if one_line.trim().is_empty() {
                        match locale {
                            UiLocale::ZhCn => {
                                format!("二进制数据 ({})", format_bytes_human(clip.payload_len))
                            }
                            UiLocale::EnUs => {
                                format!("Binary Data ({})", format_bytes_human(clip.payload_len))
                            }
                        }
                    } else {
                        one_line
                    }
                };
                let icon = if clip.mime_type.starts_with("image/") {
                    "image-x-generic-symbolic"
                } else {
                    "edit-paste-symbolic"
                };
                let clip_tag = if clip.pinned {
                    tr(locale, "置顶", "Pinned").to_string()
                } else {
                    format_relative_time(clip.updated_at_ms, now_ms, locale)
                };
                (icon, label, clip_tag, None, clip.pinned)
            }
            OmniItem::Window(win) => {
                user_content_title = true;
                let title = win
                    .title
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .or(win.app_id.as_deref())
                    .unwrap_or(tr(locale, "未命名窗口", "Wayland Window"));
                let ws_tag = win
                    .workspace_id
                    .map(|id| match locale {
                        UiLocale::ZhCn => format!("工作区 {id}"),
                        UiLocale::EnUs => format!("WS #{id}"),
                    })
                    .unwrap_or_else(|| tr(locale, "浮动", "Float").into());
                let resolved_icon = win
                    .app_id
                    .as_deref()
                    .and_then(|aid| resolve_window_icon(aid, desktop_apps))
                    .unwrap_or("preferences-system-windows-symbolic");
                (resolved_icon, title.to_string(), ws_tag, None, false)
            }
            OmniItem::Calc(res) => (
                "accessories-calculator-symbolic",
                format!("= {}", res.primary_output),
                tr(locale, "速算", "Calc").to_string(),
                None,
                false,
            ),
            OmniItem::OsAction(action, live_badge) => {
                let badge = live_badge
                    .map(str::to_string)
                    .unwrap_or_else(|| action.badge(locale).to_string());
                (
                    action.icon_name,
                    action.title(locale).to_string(),
                    badge,
                    None,
                    live_badge.is_some(),
                )
            }
            OmniItem::StudioSetting(setting) => (
                setting.icon_name,
                setting.title(locale).to_string(),
                setting.badge(locale).to_string(),
                None,
                false,
            ),
            OmniItem::Emoji(entry) => {
                let name = match locale {
                    UiLocale::ZhCn => entry.name_zh,
                    UiLocale::EnUs => entry.name_en,
                };
                let cat = match locale {
                    UiLocale::ZhCn => entry.category.label_zh(),
                    UiLocale::EnUs => entry.category.label_en(),
                };
                (
                    "face-smile-symbolic",
                    name.to_string(),
                    cat.to_string(),
                    Some(entry.glyph),
                    false,
                )
            }
            OmniItem::Snippet(snip) => {
                user_content_title = true;
                (
                    "document-edit-symbolic",
                    format!(";{}", snip.key),
                    tr(locale, "片段", "Snippet").to_string(),
                    None,
                    false,
                )
            }
            OmniItem::SnippetCmd(cmd) => match cmd {
                SnippetCommand::Add { key, .. } => (
                    "list-add-symbolic",
                    match locale {
                        UiLocale::ZhCn => format!("保存片段：{key}"),
                        UiLocale::EnUs => format!("Save snippet: {key}"),
                    },
                    tr(locale, "新增", "Add").to_string(),
                    None,
                    true,
                ),
                SnippetCommand::Remove { key } => (
                    "user-trash-symbolic",
                    match locale {
                        UiLocale::ZhCn => format!("删除片段：{key}"),
                        UiLocale::EnUs => format!("Remove snippet: {key}"),
                    },
                    tr(locale, "删除", "Remove").to_string(),
                    None,
                    true,
                ),
            },
            OmniItem::File(file) => {
                user_content_title = true;
                let icon = if file.is_dir {
                    "folder-symbolic"
                } else {
                    "text-x-generic-symbolic"
                };
                let tag = if file.is_dir {
                    tr(locale, "目录", "Dir").to_string()
                } else {
                    format_bytes_human(file.size_bytes as usize)
                };
                (icon, file.name.clone(), tag, None, false)
            }
            OmniItem::Process(proc) => {
                user_content_title = true;
                let armed = sigkill_armed_pid == Some(proc.pid);
                let tag = if armed {
                    tr(locale, "确认强杀", "SIGKILL?").to_string()
                } else {
                    format_rss_human(proc.rss_kib)
                };
                (
                    "utilities-system-monitor-symbolic",
                    format!("{} ({})", proc.name, proc.pid),
                    tag,
                    None,
                    armed,
                )
            }
        };

        if let Some(glyph) = glyph_override {
            let g_lbl = gtk4::Label::new(Some(glyph));
            g_lbl.set_width_chars(3);
            g_lbl.set_halign(gtk4::Align::Center);
            g_lbl.add_css_class("nyx-user-content");
            hbox.append(&g_lbl);
        } else {
            let img = make_omni_icon_image(icon_name, 24, app_icons);
            hbox.append(&img);
        }

        let title_lbl = gtk4::Label::new(Some(&primary));
        if user_content_title {
            title_lbl.add_css_class("nyx-user-content");
        }
        title_lbl.set_hexpand(true);
        title_lbl.set_halign(gtk4::Align::Start);
        title_lbl.set_ellipsize(pango::EllipsizeMode::End);
        title_lbl.set_single_line_mode(true);
        title_lbl.set_tooltip_text(Some(&primary));

        hbox.append(&title_lbl);
        if let OmniItem::Clipboard(clip) = item {
            let pin_toggle = gtk4::Button::from_icon_name("view-pin-symbolic");
            pin_toggle.add_css_class("nyx-icon-btn");
            if clip.pinned {
                pin_toggle.add_css_class("active");
            }
            pin_toggle.set_focus_on_click(false);
            pin_toggle.set_cursor_from_name(Some("pointer"));
            let pin_tip = if clip.pinned {
                tr(locale, "取消置顶", "Unpin")
            } else {
                tr(locale, "置顶", "Pin")
            };
            pin_toggle.set_tooltip_text(Some(pin_tip));
            pin_toggle.update_property(&[gtk4::accessible::Property::Label(pin_tip)]);
            let row_id = clip.id;
            let next_pin = !clip.pinned;
            let tx_pin = tx.clone();
            pin_toggle.connect_clicked(move |_| {
                let _ = tx_pin.send(UiEvent::TogglePinClipboard {
                    row_id,
                    pinned: next_pin,
                });
            });
            hbox.append(&pin_toggle);
        }
        if !badge.is_empty() {
            let badge_lbl = gtk4::Label::new(Some(&badge));
            badge_lbl.add_css_class("nyx-keycap");
            if accent_badge {
                badge_lbl.add_css_class("active");
            }
            hbox.append(&badge_lbl);
        }
        row.set_child(Some(&hbox));
        listbox.append(&row);
    }
}

fn load_pixbuf_as_memory_texture(path: &Path) -> Option<gdk4::Texture> {
    let pb = gdk4::gdk_pixbuf::Pixbuf::from_file_at_scale(
        path,
        APP_ICON_CACHE_SIZE,
        APP_ICON_CACHE_SIZE,
        true,
    )
    .ok()?;
    let fmt = if pb.has_alpha() {
        gdk4::MemoryFormat::R8g8b8a8
    } else {
        gdk4::MemoryFormat::R8g8b8
    };
    Some(
        gdk4::MemoryTexture::new(
            pb.width(),
            pb.height(),
            fmt,
            &pb.read_pixel_bytes(),
            pb.rowstride() as usize,
        )
        .upcast::<gdk4::Texture>(),
    )
}

pub(crate) fn rasterize_app_icon_texture(
    theme: &gtk4::IconTheme,
    icon_name: &str,
) -> Option<gdk4::Texture> {
    if Path::new(icon_name).is_absolute() {
        return load_pixbuf_as_memory_texture(Path::new(icon_name));
    }
    let paintable = theme.lookup_icon(
        icon_name,
        &[],
        APP_ICON_CACHE_SIZE,
        1,
        gtk4::TextDirection::None,
        gtk4::IconLookupFlags::empty(),
    );
    let file = paintable.file()?;
    if let Some(base) = file.basename() {
        let s = base.to_string_lossy();
        if s.contains("-symbolic.") || s.ends_with("-symbolic") {
            return None;
        }
    }
    // Rasterize strictly on CPU via GdkPixbuf -> MemoryTexture instead of calling
    // `GskRenderer::render_texture`, which retains a kernel `/dmabuf:` FD per icon in Mesa/GSK.
    let path = file.path()?;
    load_pixbuf_as_memory_texture(&path)
}

pub(crate) fn make_omni_icon_image(
    icon_name: &str,
    pixel_size: i32,
    app_icons: &BoundedIconCache<gdk4::Texture>,
) -> gtk4::Image {
    let img = if let Some(tex) = app_icons.get(icon_name) {
        gtk4::Image::from_paintable(Some(tex))
    } else if let Some(display) = gdk4::Display::default()
        && !gtk4::IconTheme::for_display(&display).has_icon(icon_name)
    {
        gtk4::Image::from_icon_name("preferences-system-symbolic")
    } else {
        gtk4::Image::from_icon_name(icon_name)
    };
    img.set_pixel_size(pixel_size);
    img
}

fn action_footer(primary: &gtk4::Button, secondary: Option<&gtk4::Button>) -> gtk4::Box {
    let btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    primary.add_css_class("nyx-action-btn");
    primary.add_css_class("primary");
    primary.set_hexpand(true);
    primary.set_focus_on_click(false);
    primary.set_cursor_from_name(Some("pointer"));
    btn_row.append(primary);
    if let Some(sec) = secondary {
        sec.add_css_class("nyx-action-btn");
        sec.set_focus_on_click(false);
        sec.set_cursor_from_name(Some("pointer"));
        btn_row.append(sec);
    }
    btn_row
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_preview_pane(
    preview_box: &gtk4::Box,
    selected: Option<&OmniItem>,
    store: Option<&StateStore>,
    loaded_payload: Option<&[u8]>,
    mode: OmniMode,
    query_empty: bool,
    locale: UiLocale,
    tex_cache: &Rc<RefCell<TextureLruCache>>,
    app_icons: &BoundedIconCache<gdk4::Texture>,
    tx: &UnboundedSender<UiEvent>,
    ctx: &OmniPreviewCtx,
) {
    clear_box_children(preview_box);

    let Some(item) = selected else {
        let empty_text = if query_empty {
            match mode {
                OmniMode::Calc => tr(
                    locale,
                    "输入算式、单位换算或色值，例如 3840/1.25、#39C5BB",
                    "Type an expression, unit conversion, or color, e.g. 3840/1.25, #39C5BB",
                ),
                OmniMode::Clipboard => {
                    tr(locale, "剪贴板历史为空", "Clipboard history is empty")
                }
                OmniMode::Windows => tr(locale, "没有打开的窗口", "No open windows"),
                OmniMode::Apps => tr(
                    locale,
                    "输入关键词搜索应用与设置，输入 > 打开命令面板，或输入算式即时求值",
                    "Search apps and settings, type > for command palette, or evaluate math",
                ),
            }
        } else {
            tr(
                locale,
                "无匹配条目 · 输入算式或关键词即时检索",
                "No matching items · Type keywords or a math expression",
            )
        };
        let empty = gtk4::Label::new(Some(empty_text));
        empty.add_css_class("nyx-caption");
        empty.set_wrap(true);
        empty.set_vexpand(true);
        preview_box.append(&empty);
        return;
    };

    let locale_code = locale.as_code();

    match item {
        OmniItem::App(app) => {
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
            title.add_css_class("nyx-headline");
            title.set_halign(gtk4::Align::Start);
            title.set_ellipsize(pango::EllipsizeMode::End);
            let sub = gtk4::Label::new(Some(&app.desktop_id));
            sub.add_css_class("nyx-overline");
            sub.set_halign(gtk4::Align::Start);
            col.append(&title);
            col.append(&sub);
            hdr.append(&icon);
            hdr.append(&col);
            preview_box.append(&hdr);

            if let Some(desc) = app.localized_comment(locale_code) {
                let d_lbl = gtk4::Label::new(Some(desc));
                d_lbl.add_css_class("nyx-caption");
                d_lbl.set_wrap(true);
                d_lbl.set_halign(gtk4::Align::Start);
                preview_box.append(&d_lbl);
            }

            let exec_prefix = tr(locale, "启动命令：", "Command: ");
            let exec_card = gtk4::Label::new(Some(&format!("{exec_prefix}{}", app.exec_raw)));
            exec_card.add_css_class("nyx-code-preview");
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
                        app: app_c.clone(),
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
                        app: app_c.clone(),
                        gpu_mode: GpuLaunchMode::Dgpu,
                    });
                });
            }
            preview_box.append(&action_footer(&launch_btn, Some(&dgpu_btn)));
        }
        OmniItem::Clipboard(clip) => {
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
            meta_lbl.add_css_class("nyx-overline");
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
                                bad.add_css_class("nyx-caption");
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
                        loading.add_css_class("nyx-caption");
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
                ocr_btn.add_css_class("nyx-action-btn");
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
                stats.add_css_class("nyx-tabular");
                stats.add_css_class("nyx-caption");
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
                code_lbl.add_css_class("nyx-code-preview");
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
                    plain_btn.add_css_class("nyx-action-btn");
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
                        json_btn.add_css_class("nyx-action-btn");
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
                        open_btn.add_css_class("nyx-action-btn");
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
        OmniItem::Window(win) => {
            let title = gtk4::Label::new(Some(
                win.title
                    .as_deref()
                    .unwrap_or(tr(locale, "未命名窗口", "Untitled Window")),
            ));
            title.add_css_class("nyx-headline");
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
            info.add_css_class("nyx-code-preview");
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
        OmniItem::Calc(res) => {
            let big = gtk4::Label::new(Some(&res.primary_output));
            big.add_css_class("nyx-headline");
            big.add_css_class("nyx-tabular");
            big.set_halign(gtk4::Align::Start);
            preview_box.append(&big);

            let sub_text = format_calc_subtitle_for_locale(res, locale);
            let sub = gtk4::Label::new(Some(&sub_text));
            sub.add_css_class("nyx-code-preview");
            sub.set_wrap(true);
            sub.set_xalign(0.0);
            preview_box.append(&sub);

            if let Some(ref sw) = res.color {
                let sw_sub = match locale {
                    UiLocale::ZhCn => format!("sRGB {}, {}, {}", sw.r, sw.g, sw.b),
                    UiLocale::EnUs => sw.oklch_summary.clone(),
                };
                preview_box.append(&build_color_swatch_widget(sw, &sw_sub, locale, tx));
            }

            let spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
            spacer.set_vexpand(true);
            preview_box.append(&spacer);

            let copy_btn = gtk4::Button::with_label(tr(
                locale,
                "复制计算结果 (Enter)",
                "Copy Result (Enter)",
            ));
            let out_txt = res.primary_output.clone();
            let toast_lbl = match locale {
                UiLocale::ZhCn => format!("已复制 {}", res.primary_output),
                UiLocale::EnUs => format!("Copied {}", res.primary_output),
            };
            let tx_c = tx.clone();
            copy_btn.connect_clicked(move |_| {
                let _ = tx_c.send(UiEvent::CopyTextAndClose {
                    text: out_txt.clone(),
                    label: toast_lbl.clone(),
                });
            });
            preview_box.append(&action_footer(&copy_btn, None));
        }
        OmniItem::OsAction(action, live_badge) => {
            let hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
            let icon = make_omni_icon_image(action.icon_name, 36, app_icons);
            let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
            let title = gtk4::Label::new(Some(action.title(locale)));
            title.add_css_class("nyx-headline");
            title.set_halign(gtk4::Align::Start);
            title.set_ellipsize(pango::EllipsizeMode::End);
            let sub_text = match live_badge {
                Some(state_txt) => format!("{} · {state_txt}", action.badge(locale)),
                None => action.badge(locale).to_string(),
            };
            let sub = gtk4::Label::new(Some(&sub_text));
            sub.add_css_class("nyx-overline");
            sub.set_halign(gtk4::Align::Start);
            col.append(&title);
            col.append(&sub);
            hdr.append(&icon);
            hdr.append(&col);
            preview_box.append(&hdr);

            let desc = gtk4::Label::new(Some(action.subtitle(locale)));
            desc.add_css_class("nyx-caption");
            desc.set_wrap(true);
            desc.set_halign(gtk4::Align::Start);
            preview_box.append(&desc);

            let meta_txt = match (action.shortcut_hint, live_badge, locale) {
                (Some(chord), Some(st), UiLocale::ZhCn) => {
                    format!("当前状态：{st}\n全局快捷键：{chord}\n执行路径：即时桌面指令总线")
                }
                (None, Some(st), UiLocale::ZhCn) => {
                    format!("当前状态：{st}\n执行路径：即时桌面指令总线")
                }
                (Some(chord), None, UiLocale::ZhCn) => {
                    format!("全局快捷键：{chord}\n执行路径：即时桌面指令总线")
                }
                (None, None, UiLocale::ZhCn) => "执行路径：即时桌面指令总线".to_string(),
                (Some(chord), Some(st), UiLocale::EnUs) => {
                    format!("Live State: {st}\nShortcut: {chord}\nExecution: Instant Shell Command Bus")
                }
                (None, Some(st), UiLocale::EnUs) => {
                    format!("Live State: {st}\nExecution: Instant Shell Command Bus")
                }
                (Some(chord), None, UiLocale::EnUs) => {
                    format!("Shortcut: {chord}\nExecution: Instant Shell Command Bus")
                }
                (None, None, UiLocale::EnUs) => "Execution: Instant Shell Command Bus".to_string(),
            };
            let meta = gtk4::Label::new(Some(&meta_txt));
            meta.add_css_class("nyx-code-preview");
            meta.set_xalign(0.0);
            meta.set_wrap(true);
            preview_box.append(&meta);

            let spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
            spacer.set_vexpand(true);
            preview_box.append(&spacer);

            let run_btn =
                gtk4::Button::with_label(tr(locale, "立即执行 (Enter)", "Execute Action (Enter)"));
            run_btn.set_tooltip_text(Some(tr(
                locale,
                "点击或按 Enter 立即执行此快捷动作",
                "Click or press Enter to run this command action",
            )));
            let ev = action.to_ui_event(locale, ctx.current_rail_style);
            let tx_c = tx.clone();
            run_btn.connect_clicked(move |_| {
                let _ = tx_c.send(UiEvent::Surface {
                    surface: ShellSurface::Launcher,
                    action: SurfaceAction::Close,
                });
                let _ = tx_c.send(ev.clone());
            });
            preview_box.append(&action_footer(&run_btn, None));
        }
        OmniItem::StudioSetting(setting) => {
            let hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
            let icon = make_omni_icon_image(setting.icon_name, 36, app_icons);
            let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
            let title = gtk4::Label::new(Some(setting.title(locale)));
            title.add_css_class("nyx-headline");
            title.set_halign(gtk4::Align::Start);
            title.set_ellipsize(pango::EllipsizeMode::End);
            let sub = gtk4::Label::new(Some(setting.badge(locale)));
            sub.add_css_class("nyx-overline");
            sub.set_halign(gtk4::Align::Start);
            col.append(&title);
            col.append(&sub);
            hdr.append(&icon);
            hdr.append(&col);
            preview_box.append(&hdr);

            let desc = gtk4::Label::new(Some(setting.subtitle(locale)));
            desc.add_css_class("nyx-caption");
            desc.set_wrap(true);
            desc.set_halign(gtk4::Align::Start);
            preview_box.append(&desc);

            let route_txt = match locale {
                UiLocale::ZhCn => format!(
                    "所属设置域：{}\n直达行为：聚焦 Studio、自动切换子标签并高亮目标卡片",
                    setting.tab.label(UiLocale::ZhCn)
                ),
                UiLocale::EnUs => format!(
                    "Domain: {}\nTarget Card: {} ({})\nAction: Focus Studio, reveal subtab, scroll & highlight",
                    setting.tab.label(UiLocale::EnUs),
                    setting.card_id,
                    setting.tab.as_slug(),
                ),
            };
            let route = gtk4::Label::new(Some(&route_txt));
            route.add_css_class("nyx-code-preview");
            route.set_xalign(0.0);
            route.set_wrap(true);
            preview_box.append(&route);

            let spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
            spacer.set_vexpand(true);
            preview_box.append(&spacer);

            let open_btn = gtk4::Button::with_label(tr(
                locale,
                "直达 Studio 设置卡片 (Enter)",
                "Open in Studio (Enter)",
            ));
            open_btn.set_tooltip_text(Some(tr(
                locale,
                "点击或按 Enter 打开 Studio 并高亮此设置卡片",
                "Click or press Enter to open and highlight this Studio card",
            )));
            let target_tab = setting.tab;
            let target_card = setting.card_id;
            let tx_c = tx.clone();
            open_btn.connect_clicked(move |_| {
                let _ = tx_c.send(UiEvent::Surface {
                    surface: ShellSurface::Launcher,
                    action: SurfaceAction::Close,
                });
                let _ = tx_c.send(UiEvent::OpenStudioCard {
                    tab: target_tab,
                    card_id: target_card.to_string(),
                });
            });
            preview_box.append(&action_footer(&open_btn, None));
        }
        OmniItem::Emoji(entry) => {
            let big = gtk4::Label::new(Some(entry.glyph));
            big.add_css_class("nyx-headline");
            big.add_css_class("nyx-user-content");
            big.set_halign(gtk4::Align::Start);
            big.set_margin_top(6);
            preview_box.append(&big);

            let name = match locale {
                UiLocale::ZhCn => entry.name_zh,
                UiLocale::EnUs => entry.name_en,
            };
            let cat = match locale {
                UiLocale::ZhCn => entry.category.label_zh(),
                UiLocale::EnUs => entry.category.label_en(),
            };
            let title = gtk4::Label::new(Some(name));
            title.add_css_class("nyx-headline");
            title.set_halign(gtk4::Align::Start);
            preview_box.append(&title);

            let meta = gtk4::Label::new(Some(&match locale {
                UiLocale::ZhCn => format!("分类：{cat}\n提示：按回车立即复制到剪贴板"),
                UiLocale::EnUs => format!("Category: {cat}\nKeywords: {}", entry.keywords),
            }));
            meta.add_css_class("nyx-code-preview");
            meta.set_xalign(0.0);
            meta.set_wrap(true);
            preview_box.append(&meta);

            let spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
            spacer.set_vexpand(true);
            preview_box.append(&spacer);

            let copy_btn =
                gtk4::Button::with_label(tr(locale, "复制符号 (Enter)", "Copy Glyph (Enter)"));
            let glyph = entry.glyph.to_string();
            let toast_lbl = match locale {
                UiLocale::ZhCn => format!("已复制 {glyph}"),
                UiLocale::EnUs => format!("Copied {glyph}"),
            };
            let tx_c = tx.clone();
            copy_btn.connect_clicked(move |_| {
                let _ = tx_c.send(UiEvent::CopyTextAndClose {
                    text: glyph.clone(),
                    label: toast_lbl.clone(),
                });
            });
            preview_box.append(&action_footer(&copy_btn, None));
        }
        OmniItem::Snippet(snip) => {
            let hdr = gtk4::Label::new(Some(&format!(";{}", snip.key)));
            hdr.add_css_class("nyx-headline");
            hdr.add_css_class("nyx-user-content");
            hdr.set_halign(gtk4::Align::Start);
            preview_box.append(&hdr);

            let body = gtk4::Label::new(Some(&snip.text));
            body.add_css_class("nyx-code-preview");
            body.add_css_class("nyx-user-content");
            body.set_xalign(0.0);
            body.set_wrap(true);
            body.set_vexpand(true);
            preview_box.append(&body);

            let hint = gtk4::Label::new(Some(tr(
                locale,
                "支持动态占位符：日期、时间、日期时间与剪贴板。新增请用 ;+ 键 = 内容，删除请用 ;- 键",
                "Placeholders: {{date}}, {{time}}, {{datetime}}, {{clipboard}}. Add: ;+ key = text · Remove: ;- key",
            )));
            hint.add_css_class("nyx-caption");
            hint.set_wrap(true);
            hint.set_halign(gtk4::Align::Start);
            preview_box.append(&hint);

            let copy_btn = gtk4::Button::with_label(tr(
                locale,
                "展开并复制 (Enter)",
                "Expand & Copy (Enter)",
            ));
            let key_c = snip.key.clone();
            let text_c = snip.text.clone();
            let on_copy = Rc::clone(&ctx.on_snippet_copy);
            copy_btn.connect_clicked(move |_| {
                on_copy(key_c.clone(), text_c.clone());
            });
            preview_box.append(&action_footer(&copy_btn, None));
        }
        OmniItem::SnippetCmd(cmd) => {
            let (title_str, detail_str, btn_lbl) = match (cmd, locale) {
                (SnippetCommand::Add { key, text }, UiLocale::ZhCn) => (
                    format!("新增或更新片段：{key}"),
                    text.clone(),
                    "立即保存 (Enter)",
                ),
                (SnippetCommand::Add { key, text }, UiLocale::EnUs) => (
                    format!("Save Snippet: {key}"),
                    text.clone(),
                    "Save Snippet (Enter)",
                ),
                (SnippetCommand::Remove { key }, UiLocale::ZhCn) => (
                    format!("删除片段：{key}"),
                    "将从本地配置原子移除此片段条目".to_string(),
                    "确认删除 (Enter)",
                ),
                (SnippetCommand::Remove { key }, UiLocale::EnUs) => (
                    format!("Remove Snippet: {key}"),
                    "Atomically remove this entry from snippets.json".to_string(),
                    "Remove (Enter)",
                ),
            };
            let title = gtk4::Label::new(Some(&title_str));
            title.add_css_class("nyx-headline");
            title.add_css_class("nyx-user-content");
            title.set_halign(gtk4::Align::Start);
            preview_box.append(&title);

            let detail = gtk4::Label::new(Some(&detail_str));
            detail.add_css_class("nyx-code-preview");
            detail.add_css_class("nyx-user-content");
            detail.set_xalign(0.0);
            detail.set_wrap(true);
            preview_box.append(&detail);

            let spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
            spacer.set_vexpand(true);
            preview_box.append(&spacer);

            let run_btn = gtk4::Button::with_label(btn_lbl);
            if matches!(cmd, SnippetCommand::Remove { .. }) {
                run_btn.add_css_class("destructive");
            }
            let cmd_c = cmd.clone();
            let on_cmd = Rc::clone(&ctx.on_snippet_cmd);
            run_btn.connect_clicked(move |_| {
                on_cmd(cmd_c.clone());
            });
            preview_box.append(&action_footer(&run_btn, None));
        }
        OmniItem::File(file) => {
            let title = gtk4::Label::new(Some(&file.name));
            title.add_css_class("nyx-headline");
            title.add_css_class("nyx-user-content");
            title.set_halign(gtk4::Align::Start);
            title.set_ellipsize(pango::EllipsizeMode::End);
            preview_box.append(&title);

            let info_txt = match locale {
                UiLocale::ZhCn => {
                    if file.is_dir {
                        format!("类型：目录\n相对路径：{}", file.rel_display)
                    } else {
                        format!(
                            "类型：文件\n大小：{}\n相对路径：{}",
                            format_bytes_human(file.size_bytes as usize),
                            file.rel_display
                        )
                    }
                }
                UiLocale::EnUs => {
                    if file.is_dir {
                        format!("Type: Directory\nPath: ~/{}", file.rel_display)
                    } else {
                        format!(
                            "Type: File\nSize: {}\nPath: ~/{}",
                            format_bytes_human(file.size_bytes as usize),
                            file.rel_display
                        )
                    }
                }
            };
            let info = gtk4::Label::new(Some(&info_txt));
            info.add_css_class("nyx-code-preview");
            info.add_css_class("nyx-user-content");
            info.set_xalign(0.0);
            info.set_wrap(true);
            preview_box.append(&info);

            let spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
            spacer.set_vexpand(true);
            preview_box.append(&spacer);

            let open_btn =
                gtk4::Button::with_label(tr(locale, "打开 (Enter)", "Open (Enter)"));
            let path_open = file.path.clone();
            let tx_open = tx.clone();
            open_btn.connect_clicked(move |_| {
                let _ = tx_open.send(UiEvent::Surface {
                    surface: ShellSurface::Launcher,
                    action: SurfaceAction::Close,
                });
                open_path_detached(path_open.clone());
            });

            let copy_btn = gtk4::Button::with_label(tr(
                locale,
                "复制路径 (Shift+Enter)",
                "Copy Path (Shift+Enter)",
            ));
            let path_str = file.path.to_string_lossy().into_owned();
            let toast_lbl = match locale {
                UiLocale::ZhCn => format!("已复制路径 {}", file.name),
                UiLocale::EnUs => format!("Copied path {}", file.name),
            };
            let tx_cp = tx.clone();
            copy_btn.connect_clicked(move |_| {
                let _ = tx_cp.send(UiEvent::CopyTextAndClose {
                    text: path_str.clone(),
                    label: toast_lbl.clone(),
                });
            });
            preview_box.append(&action_footer(&open_btn, Some(&copy_btn)));
        }
        OmniItem::Process(proc) => {
            let armed = ctx.sigkill_armed_pid == Some(proc.pid);
            let title = gtk4::Label::new(Some(&proc.name));
            title.add_css_class("nyx-headline");
            title.add_css_class("nyx-user-content");
            title.set_halign(gtk4::Align::Start);
            title.set_ellipsize(pango::EllipsizeMode::End);
            preview_box.append(&title);

            let rss_str = format_rss_human(proc.rss_kib);
            let info_txt = match locale {
                UiLocale::ZhCn => format!(
                    "进程号：{}\n常驻内存：{rss_str}\n运行状态：{}\n命令行：{}",
                    proc.pid,
                    proc.state,
                    if proc.cmdline.is_empty() {
                        "-"
                    } else {
                        &proc.cmdline
                    }
                ),
                UiLocale::EnUs => format!(
                    "PID: {}\nRSS: {rss_str}\nState: {}\nCommand: {}",
                    proc.pid,
                    proc.state,
                    if proc.cmdline.is_empty() {
                        "-"
                    } else {
                        &proc.cmdline
                    }
                ),
            };
            let info = gtk4::Label::new(Some(&info_txt));
            info.add_css_class("nyx-code-preview");
            info.add_css_class("nyx-user-content");
            info.set_xalign(0.0);
            info.set_wrap(true);
            info.set_wrap_mode(pango::WrapMode::WordChar);
            preview_box.append(&info);

            let spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
            spacer.set_vexpand(true);
            preview_box.append(&spacer);

            let term_btn = gtk4::Button::with_label(tr(
                locale,
                "礼貌结束 (Enter)",
                "Terminate (Enter)",
            ));
            let pid_t = proc.pid;
            let name_t = proc.name.clone();
            let on_term = Rc::clone(&ctx.on_process_signal);
            term_btn.connect_clicked(move |_| {
                on_term(pid_t, name_t.clone(), false);
            });

            let kill_btn = gtk4::Button::with_label(if armed {
                tr(locale, "再次确认强制终止", "Confirm Force Kill")
            } else {
                tr(locale, "强制终止 (Shift+Enter)", "Force Kill (Shift+Enter)")
            });
            kill_btn.add_css_class("destructive");
            let pid_k = proc.pid;
            let name_k = proc.name.clone();
            let on_kill = Rc::clone(&ctx.on_process_signal);
            kill_btn.connect_clicked(move |_| {
                on_kill(pid_k, name_k.clone(), true);
            });
            preview_box.append(&action_footer(&term_btn, Some(&kill_btn)));
        }
    }
}

fn append_image_preview_widgets(preview_box: &gtk4::Box, tex: &gdk4::Texture, locale: UiLocale) {
    let dim_txt = match locale {
        UiLocale::ZhCn => format!("像素尺寸：{}px × {}px", tex.width(), tex.height()),
        UiLocale::EnUs => format!("Dimensions: {}px × {}px", tex.width(), tex.height()),
    };
    let dim_lbl = gtk4::Label::new(Some(&dim_txt));
    dim_lbl.add_css_class("nyx-tabular");
    dim_lbl.add_css_class("nyx-caption");
    dim_lbl.set_halign(gtk4::Align::Start);
    preview_box.append(&dim_lbl);

    let pic = gtk4::Picture::for_paintable(tex);
    pic.set_content_fit(gtk4::ContentFit::Contain);
    pic.set_can_shrink(true);
    pic.set_vexpand(true);
    preview_box.append(&pic);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ColorSwatchReadouts {
    pub hex: String,
    pub rgb_display: String,
    pub rgb_copy: String,
    pub hsl_tag: String,
    pub hsl_display: String,
    pub hsl_copy: String,
    pub oklch_display: String,
    pub oklch_copy: String,
}

pub(crate) fn format_color_swatch_readouts(
    swatch: &ColorSwatchInfo,
    locale: UiLocale,
) -> ColorSwatchReadouts {
    let alpha_ratio = f64::from(swatch.a) / 255.0;
    let (rgb_display, rgb_copy) = if swatch.a == 255 {
        (
            format!("RGB({}, {}, {})", swatch.r, swatch.g, swatch.b),
            format!("rgb({}, {}, {})", swatch.r, swatch.g, swatch.b),
        )
    } else {
        (
            format!(
                "RGBA({}, {}, {}, {:.2})",
                swatch.r, swatch.g, swatch.b, alpha_ratio
            ),
            format!(
                "rgba({}, {}, {}, {:.2})",
                swatch.r, swatch.g, swatch.b, alpha_ratio
            ),
        )
    };

    let hsl_inner = swatch
        .hsl_summary
        .strip_prefix("HSL(")
        .and_then(|s| s.strip_suffix(')'))
        .unwrap_or(&swatch.hsl_summary);
    let hsl_args = hsl_inner.replace('°', "");
    let hsl_copy = if swatch.a == 255 {
        format!("hsl({hsl_args})")
    } else {
        format!("hsla({hsl_args}, {alpha_ratio:.2})")
    };
    let (hsl_tag, hsl_display) = match locale {
        UiLocale::ZhCn => ("色相明度".to_string(), format!("({hsl_inner})")),
        UiLocale::EnUs => ("HSL".to_string(), swatch.hsl_summary.clone()),
    };

    let oklch_inner = swatch
        .oklch_summary
        .strip_prefix("OKLCH(")
        .and_then(|s| s.strip_suffix(')'))
        .unwrap_or(&swatch.oklch_summary);
    let oklch_args = oklch_inner.replace([',', '°'], "");
    let oklch_args = oklch_args.split_whitespace().collect::<Vec<_>>().join(" ");
    let oklch_copy = if swatch.a == 255 {
        format!("oklch({oklch_args})")
    } else {
        format!("oklch({oklch_args} / {alpha_ratio:.2})")
    };

    ColorSwatchReadouts {
        hex: swatch.hex.clone(),
        rgb_display,
        rgb_copy,
        hsl_tag,
        hsl_display,
        hsl_copy,
        oklch_display: swatch.oklch_summary.clone(),
        oklch_copy,
    }
}

pub(crate) fn format_calc_subtitle_for_locale(
    res: &OmniEvalResult,
    locale: UiLocale,
) -> String {
    match locale {
        UiLocale::EnUs => res.subtitle.clone(),
        UiLocale::ZhCn => {
            if let Some(ref sw) = res.color {
                format!(
                    "RGB {}, {}, {} · HEX {} · OKLCH 色彩空间",
                    sw.r, sw.g, sw.b, sw.hex
                )
            } else if !res.subtitle.trim().is_empty()
                && validate_single_language_copy(UiLocale::ZhCn, &res.subtitle).is_ok()
            {
                format!("即时求值 · {}", res.subtitle)
            } else {
                format!("即时算式与进制求值 · 结果 {}", res.primary_output)
            }
        }
    }
}

fn append_swatch_copy_row(
    card: &gtk4::Box,
    tag: &str,
    display_val: &str,
    copy_val: String,
    tooltip: &str,
    locale: UiLocale,
    tx: &UnboundedSender<UiEvent>,
) {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);

    let tag_lbl = gtk4::Label::new(Some(tag));
    tag_lbl.add_css_class("nyx-overline");
    tag_lbl.set_width_chars(7);
    tag_lbl.set_xalign(0.0);

    let val_lbl = gtk4::Label::new(Some(display_val));
    val_lbl.add_css_class("nyx-caption");
    val_lbl.add_css_class("nyx-tabular");
    val_lbl.set_hexpand(true);
    val_lbl.set_xalign(0.0);
    val_lbl.set_ellipsize(pango::EllipsizeMode::End);

    let copy_btn = gtk4::Button::with_label(tr(locale, "复制", "Copy"));
    copy_btn.add_css_class("nyx-action-btn");
    copy_btn.set_cursor_from_name(Some("pointer"));
    copy_btn.set_tooltip_text(Some(tooltip));
    copy_btn.update_property(&[gtk4::accessible::Property::Label(tooltip)]);
    let toast_lbl = match locale {
        UiLocale::ZhCn => format!("已复制 {copy_val}"),
        UiLocale::EnUs => format!("Copied {copy_val}"),
    };
    let tx_c = tx.clone();
    copy_btn.connect_clicked(move |_| {
        let _ = tx_c.send(UiEvent::CopyTextAndClose {
            text: copy_val.clone(),
            label: toast_lbl.clone(),
        });
    });

    row.append(&tag_lbl);
    row.append(&val_lbl);
    row.append(&copy_btn);
    card.append(&row);
}

fn trace_rounded_rect(cr: &gtk4::cairo::Context, wf: f64, hf: f64, rad: f64) {
    let r = rad.min(wf * 0.5).min(hf * 0.5);
    cr.new_sub_path();
    cr.arc(wf - r, r, r, -std::f64::consts::FRAC_PI_2, 0.0);
    cr.arc(wf - r, hf - r, r, 0.0, std::f64::consts::FRAC_PI_2);
    cr.arc(r, hf - r, r, std::f64::consts::FRAC_PI_2, std::f64::consts::PI);
    cr.arc(r, r, r, std::f64::consts::PI, 1.5 * std::f64::consts::PI);
    cr.close_path();
}

pub(crate) fn swatch_foreground_is_light(r: u8, g: u8, b: u8, a: u8) -> bool {
    let alpha = f64::from(a) / 255.0;
    // Composite against the neutral mid-tone checkerboard backdrop (`#DADEE4`) so translucent
    // swatches always select readable `#HEX` foreground contrast.
    let backdrop = selandia_design::Rgb::new(218, 222, 228);
    let fg = selandia_design::Rgb::new(r, g, b);
    let composited = backdrop.mix(fg, alpha);
    composited.contrast_ratio(selandia_design::Rgb::WHITE)
        >= composited.contrast_ratio(selandia_design::Rgb::BLACK)
}

fn build_color_swatch_widget(
    swatch: &ColorSwatchInfo,
    subtitle: &str,
    locale: UiLocale,
    tx: &UnboundedSender<UiEvent>,
) -> gtk4::Box {
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    card.add_css_class("nyx-bento-card");

    let light_fg = swatch_foreground_is_light(swatch.r, swatch.g, swatch.b, swatch.a);
    let is_translucent = swatch.a < 255;

    let overlay = gtk4::Overlay::new();
    let area = gtk4::DrawingArea::new();
    area.set_content_height(72);
    area.set_hexpand(true);
    let rgba = gdk4::RGBA::new(
        f32::from(swatch.r) / 255.0,
        f32::from(swatch.g) / 255.0,
        f32::from(swatch.b) / 255.0,
        f32::from(swatch.a) / 255.0,
    );
    area.set_draw_func(move |_, cr, w, h| {
        let wf = f64::from(w);
        let hf = f64::from(h);
        trace_rounded_rect(cr, wf, hf, 10.0);
        if is_translucent {
            let _ = cr.save();
            cr.clip_preserve();
            cr.set_source_rgba(0.91, 0.92, 0.94, 1.0);
            let _ = cr.paint();
            cr.set_source_rgba(0.76, 0.78, 0.82, 1.0);
            let tile = 8.0_f64;
            let cols = (wf / tile).ceil() as i32;
            let rows = (hf / tile).ceil() as i32;
            for row in 0..rows {
                for col in 0..cols {
                    if (row + col) % 2 == 1 {
                        cr.rectangle(f64::from(col) * tile, f64::from(row) * tile, tile, tile);
                    }
                }
            }
            let _ = cr.fill();
            let _ = cr.restore();
            trace_rounded_rect(cr, wf, hf, 10.0);
        }
        cr.set_source_rgba(
            f64::from(rgba.red()),
            f64::from(rgba.green()),
            f64::from(rgba.blue()),
            f64::from(rgba.alpha()),
        );
        let _ = cr.fill_preserve();
        cr.set_line_width(1.0);
        if light_fg {
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.22);
        } else {
            cr.set_source_rgba(0.0, 0.0, 0.0, 0.16);
        }
        let _ = cr.stroke();
    });
    overlay.set_child(Some(&area));

    let hex_badge = gtk4::Label::new(Some(&swatch.hex));
    hex_badge.add_css_class("nyx-headline");
    hex_badge.add_css_class("nyx-tabular");
    hex_badge.set_halign(gtk4::Align::Center);
    hex_badge.set_valign(gtk4::Align::Center);
    hex_badge.add_css_class(if light_fg {
        "nyx-swatch-fg-light"
    } else {
        "nyx-swatch-fg-dark"
    });
    overlay.add_overlay(&hex_badge);
    card.append(&overlay);

    let sub_lbl = gtk4::Label::new(Some(subtitle));
    sub_lbl.add_css_class("nyx-caption");
    sub_lbl.set_wrap(true);
    sub_lbl.set_halign(gtk4::Align::Start);
    card.append(&sub_lbl);

    let readouts = format_color_swatch_readouts(swatch, locale);
    append_swatch_copy_row(
        &card,
        "HEX",
        &readouts.hex,
        readouts.hex.clone(),
        tr(locale, "复制 HEX", "Copy HEX"),
        locale,
        tx,
    );
    append_swatch_copy_row(
        &card,
        "RGB",
        &readouts.rgb_display,
        readouts.rgb_copy,
        tr(locale, "复制 RGB", "Copy RGB"),
        locale,
        tx,
    );
    append_swatch_copy_row(
        &card,
        &readouts.hsl_tag,
        &readouts.hsl_display,
        readouts.hsl_copy,
        tr(locale, "复制色相明度", "Copy HSL"),
        locale,
        tx,
    );
    append_swatch_copy_row(
        &card,
        "OKLCH",
        &readouts.oklch_display,
        readouts.oklch_copy,
        tr(locale, "复制 OKLCH", "Copy OKLCH"),
        locale,
        tx,
    );

    card
}
