//! Omni-Ray left-pane `GtkListBox` row builder, CPU-only `GdkPixbuf` app icon rasterizer,
//! and shared action footer helper.
//!
//! - **Owns**: `OmniPreviewCtx`, `MAX_CODE_PREVIEW_CHARS`, `APP_ICON_CACHE_SIZE`,
//!   `populate_omni_listbox`, `decode_icon_bitmap_from_path`, `resolve_app_icon_path`,
//!   `make_omni_icon_image`, and `action_footer`.
//! - **Does NOT own**: Right-pane preview builders (`preview_items_media`, `preview_items_tools`)
//!   or OKLCH color swatch rendering (`color_swatches`).

use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{RailStyle, UiLocale};
use niridesk_sys::DesktopAppEntry;
use niridesk_sys::apps_and_store::SnippetCommand;
use niridesk_sys::fs_safe::read_bytes_bounded_strict;
use tokio::sync::mpsc::UnboundedSender;

use super::super::power_modes::format_rss_human;
use super::super::query_engine::{
    BoundedIconCache, OmniItem, format_relative_time, resolve_window_icon,
};
use super::super::sanitize::sanitize_single_line;
use crate::state::{UiEvent, format_bytes_human};
use crate::surfaces::rail::bundled_icons::rasterize_svg_rgba8;
use crate::surfaces::{clear_listbox_rows, decode_file_to_rgba_bounded};

/// Lightweight main-loop action callbacks passed into preview footer buttons for local
/// power-mode actions that do not require new `UiEvent` variants in `state.rs`.
#[derive(Clone)]
pub(crate) struct OmniPreviewCtx {
    pub current_rail_style: RailStyle,
    pub pending_signal: Option<super::super::SignalPrompt>,
    pub ocr_busy_clip_id: Option<i64>,
    pub on_snippet_copy: Rc<dyn Fn(String, String)>,
    pub on_snippet_cmd: Rc<dyn Fn(SnippetCommand)>,
    pub on_process_signal: Rc<dyn Fn(niridesk_sys::ProcessTarget, String, bool)>,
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
    pending_signal: Option<super::super::SignalPrompt>,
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
                    let sz = format_bytes_human(clip.payload_len);
                    match (clip.dimensions(), locale) {
                        (Some((w, h)), UiLocale::ZhCn) => format!("图像 {w}×{h} ({sz})"),
                        (Some((w, h)), UiLocale::EnUs) => format!("Image {w}×{h} ({sz})"),
                        (None, UiLocale::ZhCn) => format!("图像数据 ({sz})"),
                        (None, UiLocale::EnUs) => format!("Image Data ({sz})"),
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
                    SnippetCommand::Undo => (
                        "edit-undo-symbolic",
                        tr(locale, "撤销上次片段更改", "Undo last snippet edit").to_owned(),
                        tr(locale, "撤销", "Undo").to_owned(),
                        None,
                        true,
                    ),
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
                let prompt = pending_signal.filter(|p| proc.target == Some(p.target));
                let armed = prompt.is_some();
                let tag = if let Some(p) = prompt {
                    if p.force {
                        tr(locale, "确认强制终止", "Force kill?").to_owned()
                    } else {
                        tr(locale, "确认结束", "Terminate?").to_owned()
                    }
                } else if proc.target.is_none() {
                    tr(locale, "只读", "Read only").to_owned()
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
            let desktop = matches!(item, OmniItem::App(_) | OmniItem::Window(_));
            let img = make_omni_icon_image_with_theme(icon_name, 24, app_icons, icon_theme.as_ref(), desktop);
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
#[derive(Clone)]
pub(crate) struct DecodedIconBitmap {
    pub(crate) width: i32,
    pub(crate) height: i32,
    pub(crate) has_alpha: bool,
    pub(crate) rowstride: usize,
    pub(crate) pixels: Vec<u8>,
}

const MAX_ICON_SVG_BYTES: usize = 2 * 1024 * 1024;
const MAX_ICON_RASTER_BYTES: u64 = 4 * 1024 * 1024;

fn has_recognized_icon_extension(path: &Path) -> bool {
    const EXTS: [&str; 8] = ["svg", "svgz", "png", "xpm", "ico", "webp", "jpg", "jpeg"];
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| EXTS.iter().any(|k| ext.eq_ignore_ascii_case(k)))
}

fn is_svg_icon_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("svg") || e.eq_ignore_ascii_case("svgz"))
}

/// Validate `path` is an absolute regular image file (or symlink chain to one) with no NUL/`..`.
fn resolve_safe_icon_file(path: &Path) -> Option<PathBuf> {
    if path.as_os_str().as_encoded_bytes().contains(&0)
        || !path.is_absolute()
        || path.components().any(|c| matches!(c, Component::ParentDir))
        || !has_recognized_icon_extension(path)
    {
        return None;
    }
    let ft = std::fs::symlink_metadata(path).ok()?.file_type();
    if ft.is_file() {
        return Some(path.to_path_buf());
    }
    if !ft.is_symlink() {
        return None;
    }
    let target = std::fs::canonicalize(path).ok()?;
    if target.as_os_str().as_encoded_bytes().contains(&0) || !has_recognized_icon_extension(&target)
    {
        return None;
    }
    std::fs::symlink_metadata(&target).ok()?.file_type().is_file().then_some(target)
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

/// Decode a desktop icon file strictly on CPU into an owned `Send` RGBA8 bitmap.
/// Uses in-process `librsvg` (via `rasterize_svg_rgba8`) for `.svg`/`.svgz` to avoid Arch
/// `gdk-pixbuf 2.44`'s `libglycin-2` thread bursts, and `O_NOFOLLOW` bounded reads for all files.
pub(crate) fn decode_icon_bitmap_from_path(path: &Path) -> Option<DecodedIconBitmap> {
    let read_path = resolve_safe_icon_file(path)?;
    let (width, height, pixels) = if is_svg_icon_path(path) || is_svg_icon_path(&read_path) {
        let bytes = read_bytes_bounded_strict(&read_path, MAX_ICON_SVG_BYTES, true).ok()?;
        let dim = u16::try_from(APP_ICON_CACHE_SIZE).ok()?;
        let (w, h, px) = rasterize_svg_rgba8(&bytes, dim, dim, None)?;
        (i32::from(w), i32::from(h), px)
    } else {
        let (px, w, h) = decode_file_to_rgba_bounded(&read_path, APP_ICON_CACHE_SIZE, APP_ICON_CACHE_SIZE, MAX_ICON_RASTER_BYTES)?;
        (i32::try_from(w).ok()?, i32::try_from(h).ok()?, px)
    };
    let rowstride = usize::try_from(width).ok()?.checked_mul(4)?;
    if width <= 0 || height <= 0 || pixels.len() < rowstride.checked_mul(usize::try_from(height).ok()?)? {
        return None;
    }
    Some(DecodedIconBitmap { width, height, has_alpha: true, rowstride, pixels })
}

/// Wrap an already-decoded CPU bitmap into a `gdk4::MemoryTexture` without DMA-BUF retention.
pub(crate) fn texture_from_decoded_bitmap(bmp: DecodedIconBitmap) -> gdk4::Texture {
    let fmt = if bmp.has_alpha { gdk4::MemoryFormat::R8g8b8a8 } else { gdk4::MemoryFormat::R8g8b8 };
    gdk4::MemoryTexture::new(bmp.width, bmp.height, fmt, &glib::Bytes::from_owned(bmp.pixels), bmp.rowstride)
        .upcast::<gdk4::Texture>()
}

fn make_omni_icon_image_with_theme(
    icon_name: &str,
    pixel_size: i32,
    app_icons: &BoundedIconCache<gdk4::Texture>,
    icon_theme: Option<&gtk4::IconTheme>,
    desktop: bool,
) -> gtk4::Image {
    let img = if let Some(tex) = app_icons.get(icon_name) {
        gtk4::Image::from_paintable(Some(tex))
    } else if desktop && !icon_name.ends_with("-symbolic") {
        // Complex SVG gradients can block the first frame (and thus the
        // keyboard grab) in GSK. The worker supplies a compact bitmap later.
        app_icons.waiting_image(icon_name)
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
    desktop: bool,
) -> gtk4::Image {
    let icon_theme = gdk4::Display::default().map(|d| gtk4::IconTheme::for_display(&d));
    make_omni_icon_image_with_theme(icon_name, pixel_size, app_icons, icon_theme.as_ref(), desktop)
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
