//! Omni-Ray left-pane `GtkListBox` row builder, CPU-only `GdkPixbuf` app icon rasterizer,
//! and shared action footer helper.
//!
//! - **Owns**: `OmniPreviewCtx`, `MAX_CODE_PREVIEW_CHARS`, `APP_ICON_CACHE_SIZE`,
//!   `populate_omni_listbox`, `load_pixbuf_as_memory_texture`, `rasterize_app_icon_texture`,
//!   `make_omni_icon_image`, and `action_footer`.
//! - **Does NOT own**: Right-pane preview builders (`preview_items_media`, `preview_items_tools`)
//!   or OKLCH color swatch rendering (`color_swatches`).

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{RailStyle, UiLocale};
use niridesk_sys::DesktopAppEntry;
use niridesk_sys::apps_and_store::SnippetCommand;
use tokio::sync::mpsc::UnboundedSender;

use super::super::power_modes::format_rss_human;
use super::super::query_engine::{
    BoundedIconCache, OmniItem, format_relative_time, resolve_window_icon,
};
use super::super::sanitize::sanitize_single_line;
use crate::state::{UiEvent, format_bytes_human};
use crate::surfaces::clear_listbox_rows;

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

pub(super) const MAX_CODE_PREVIEW_CHARS: usize = 3072;
const APP_ICON_CACHE_SIZE: i32 = 48;

/// Populate `listbox` with row widgets matching `items` in strict single-language `locale`.
// Flat listbox widget, item slice, locale, cache, and mode params (8 args) avoid a single-use struct.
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
    let icon_theme = gdk4::Display::default().map(|d| gtk4::IconTheme::for_display(&d));

    for item in items {
        let row = gtk4::ListBoxRow::new();
        row.add_css_class("nd-omniray-row");
        row.set_cursor_from_name(Some("pointer"));
        let hbox = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);

        let mut user_content_title = false;
        let (icon_name, primary, badge, glyph_override, accent_badge) = match item {
            OmniItem::App(app) => {
                user_content_title = true;
                (
                    app.icon
                        .as_deref()
                        .unwrap_or("application-x-executable-symbolic"),
                    sanitize_single_line(app.localized_name(locale_code)),
                    if app.prefers_dgpu {
                        tr(locale, "独显", "dGPU").to_string()
                    } else {
                        String::new()
                    },
                    None,
                    false,
                )
            }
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
                    let one_line: String = sanitize_single_line(raw_prev)
                        .chars()
                        .take(44)
                        .collect();
                    if one_line.is_empty() {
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
                (resolved_icon, sanitize_single_line(title), ws_tag, None, false)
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
                    format!(";{}", sanitize_single_line(&snip.key)),
                    tr(locale, "片段", "Snippet").to_string(),
                    None,
                    false,
                )
            }
            OmniItem::SnippetCmd(cmd) => {
                user_content_title = true;
                match cmd {
                    SnippetCommand::Add { key, .. } => {
                        let clean_key = sanitize_single_line(key);
                        (
                            "list-add-symbolic",
                            match locale {
                                UiLocale::ZhCn => format!("保存片段：{clean_key}"),
                                UiLocale::EnUs => format!("Save snippet: {clean_key}"),
                            },
                            tr(locale, "新增", "Add").to_string(),
                            None,
                            true,
                        )
                    }
                    SnippetCommand::Remove { key } => {
                        let clean_key = sanitize_single_line(key);
                        (
                            "user-trash-symbolic",
                            match locale {
                                UiLocale::ZhCn => format!("删除片段：{clean_key}"),
                                UiLocale::EnUs => format!("Remove snippet: {clean_key}"),
                            },
                            tr(locale, "删除", "Remove").to_string(),
                            None,
                            true,
                        )
                    }
                }
            }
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
                    format_bytes_human(usize::try_from(file.size_bytes).unwrap_or(usize::MAX))
                };
                (icon, sanitize_single_line(&file.name), tag, None, false)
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
                    format!("{} ({})", sanitize_single_line(&proc.name), proc.pid),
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
            g_lbl.add_css_class("nd-user-content");
            hbox.append(&g_lbl);
        } else {
            let img = make_omni_icon_image_with_theme(icon_name, 24, app_icons, icon_theme.as_ref());
            hbox.append(&img);
        }

        let title_lbl = gtk4::Label::new(Some(&primary));
        if user_content_title {
            title_lbl.add_css_class("nd-user-content");
        }
        title_lbl.set_hexpand(true);
        title_lbl.set_halign(gtk4::Align::Start);
        title_lbl.set_ellipsize(pango::EllipsizeMode::End);
        title_lbl.set_single_line_mode(true);
        title_lbl.set_tooltip_text(Some(&primary));

        hbox.append(&title_lbl);
        if let OmniItem::Clipboard(clip) = item {
            let pin_toggle = gtk4::Button::from_icon_name("view-pin-symbolic");
            pin_toggle.add_css_class("nd-icon-btn");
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
            badge_lbl.add_css_class("nd-keycap");
            if accent_badge {
                badge_lbl.add_css_class("active");
            }
            hbox.append(&badge_lbl);
        }
        row.set_child(Some(&hbox));
        listbox.append(&row);
    }
}

/// Pure CPU `Send` bitmap decoded off the GTK main thread for zero-stall icon caching.
pub(crate) struct DecodedIconBitmap {
    pub(crate) width: i32,
    pub(crate) height: i32,
    pub(crate) has_alpha: bool,
    pub(crate) rowstride: usize,
    pub(crate) pixels: Vec<u8>,
}

/// Resolve a non-symbolic desktop icon name to its on-disk path on the GTK main thread
/// (pure theme index lookup; performs no image decoding or file read).
pub(crate) fn resolve_app_icon_path(theme: &gtk4::IconTheme, icon_name: &str) -> Option<PathBuf> {
    if Path::new(icon_name).is_absolute() {
        return Some(PathBuf::from(icon_name));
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
    file.path()
}

/// Decode a desktop icon file strictly on CPU (`GdkPixbuf`) into an owned `Send` bitmap.
/// Safe to execute inside `gio::spawn_blocking` so SVG/PNG decoding never stalls the GTK main loop.
pub(crate) fn decode_icon_bitmap_from_path(path: &Path) -> Option<DecodedIconBitmap> {
    let pb = gdk4::gdk_pixbuf::Pixbuf::from_file_at_scale(
        path,
        APP_ICON_CACHE_SIZE,
        APP_ICON_CACHE_SIZE,
        true,
    )
    .ok()?;
    let width = pb.width();
    let height = pb.height();
    let has_alpha = pb.has_alpha();
    let rowstride = usize::try_from(pb.rowstride()).ok()?;
    let pixels = pb.read_pixel_bytes().to_vec();
    let bpp = if has_alpha { 4usize } else { 3usize };
    let min_row_bytes = usize::try_from(width).ok()?.checked_mul(bpp)?;
    let h_minus_1 = usize::try_from(height.checked_sub(1)?).ok()?;
    let min_len = h_minus_1.checked_mul(rowstride)?.checked_add(min_row_bytes)?;
    if width <= 0 || height <= 0 || rowstride < min_row_bytes || pixels.len() < min_len {
        return None;
    }
    Some(DecodedIconBitmap {
        width,
        height,
        has_alpha,
        rowstride,
        pixels,
    })
}

/// Wrap an already-decoded CPU bitmap into a `gdk4::MemoryTexture` without DMA-BUF retention.
pub(crate) fn texture_from_decoded_bitmap(bmp: DecodedIconBitmap) -> gdk4::Texture {
    let fmt = if bmp.has_alpha {
        gdk4::MemoryFormat::R8g8b8a8
    } else {
        gdk4::MemoryFormat::R8g8b8
    };
    gdk4::MemoryTexture::new(
        bmp.width,
        bmp.height,
        fmt,
        &glib::Bytes::from_owned(bmp.pixels),
        bmp.rowstride,
    )
    .upcast::<gdk4::Texture>()
}

fn load_pixbuf_as_memory_texture(path: &Path) -> Option<gdk4::Texture> {
    decode_icon_bitmap_from_path(path).map(texture_from_decoded_bitmap)
}

pub(crate) fn rasterize_app_icon_texture(
    theme: &gtk4::IconTheme,
    icon_name: &str,
) -> Option<gdk4::Texture> {
    // Rasterize strictly on CPU via GdkPixbuf -> MemoryTexture instead of calling
    // `GskRenderer::render_texture`, which retains a kernel `/dmabuf:` FD per icon in Mesa/GSK.
    let path = resolve_app_icon_path(theme, icon_name)?;
    load_pixbuf_as_memory_texture(&path)
}

fn make_omni_icon_image_with_theme(
    icon_name: &str,
    pixel_size: i32,
    app_icons: &BoundedIconCache<gdk4::Texture>,
    icon_theme: Option<&gtk4::IconTheme>,
) -> gtk4::Image {
    let img = if let Some(tex) = app_icons.get(icon_name) {
        gtk4::Image::from_paintable(Some(tex))
    } else if icon_theme.is_some_and(|theme| !theme.has_icon(icon_name)) {
        gtk4::Image::from_icon_name("preferences-system-symbolic")
    } else {
        gtk4::Image::from_icon_name(icon_name)
    };
    img.set_pixel_size(pixel_size);
    img
}

pub(super) fn make_omni_icon_image(
    icon_name: &str,
    pixel_size: i32,
    app_icons: &BoundedIconCache<gdk4::Texture>,
) -> gtk4::Image {
    let icon_theme = gdk4::Display::default().map(|d| gtk4::IconTheme::for_display(&d));
    make_omni_icon_image_with_theme(icon_name, pixel_size, app_icons, icon_theme.as_ref())
}

pub(super) fn action_footer(primary: &gtk4::Button, secondary: Option<&gtk4::Button>) -> gtk4::Box {
    let btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    primary.add_css_class("nd-action-btn");
    primary.add_css_class("primary");
    primary.set_hexpand(true);
    primary.set_focus_on_click(false);
    primary.set_cursor_from_name(Some("pointer"));
    btn_row.append(primary);
    if let Some(sec) = secondary {
        sec.add_css_class("nd-action-btn");
        sec.set_focus_on_click(false);
        sec.set_cursor_from_name(Some("pointer"));
        btn_row.append(sec);
    }
    btn_row
}
