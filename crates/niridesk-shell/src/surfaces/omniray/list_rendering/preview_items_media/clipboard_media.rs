//! Omni-Ray right-pane preview orchestrator for `Clipboard` items and image payload rendering.
//!
//! ## What This Module Owns
//! - [`render_clipboard_preview`]: renders the localized metadata header, delegates to image or
//!   text preview builders (`clipboard_text`), appends the optional transform row, and attaches
//!   the auto-paste / pin footer.
//! - [`format_clipboard_meta_text`]: pure localized header string formatter.
//! - Image decoding via `TextureLruCache`, corrupt-header fallback, async load trigger, and
//!   offline OCR trigger button.
//!
//! ## What This Module Does NOT Own
//! - Text clipboard sampling, color swatch detection, or plain/JSON/URL transforms
//!   (`clipboard_text`).
//! - App or window previews (`app_and_window`).
//! - Actual Tesseract subprocess execution (`super::super::super::clipboard_ops::ocr_runner`).
//!
//! ## Safety & Isolation Boundaries
//! - Zero `.unwrap()`/`.expect()` and zero `unsafe`; corrupt or truncated image bytes degrade
//!   gracefully to an explanatory caption while keeping raw bytes copyable.
//! - `tex_cache` borrows are scoped tightly and never held across GTK signal emissions.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{ClipboardSummary, StateStore};
use tokio::sync::mpsc::UnboundedSender;

use super::super::super::query_engine::TextureLruCache;
use super::super::listbox_and_icons::{OmniPreviewCtx, action_footer};
use super::clipboard_text::render_clipboard_text_section;
use crate::state::{UiEvent, format_bytes_human};

/// Format localized kind, byte-size, and pinned status metadata for a clipboard preview header.
pub(super) fn format_clipboard_meta_text(
    is_image: bool,
    payload_len: usize,
    pinned: bool,
    locale: UiLocale,
) -> String {
    let pin_suffix = if pinned {
        tr(locale, " · 已置顶", " · Pinned")
    } else {
        ""
    };
    let kind_str = if is_image {
        tr(locale, "剪贴板图像", "Clipboard Image")
    } else {
        tr(locale, "剪贴板文本", "Clipboard Text")
    };
    format!(
        "{kind_str} · {}{pin_suffix}",
        format_bytes_human(payload_len)
    )
}

/// Render the right-pane live preview for a clipboard history entry (image or text).
// Flat preview container, clipboard summary, cache, and dispatch params (8 args).
#[allow(clippy::too_many_arguments)]
pub(in crate::surfaces::omniray::list_rendering) fn render_clipboard_preview(
    preview_box: &gtk4::Box,
    clip: &ClipboardSummary,
    store: Option<&StateStore>,
    loaded_payload: Option<&[u8]>,
    locale: UiLocale,
    tex_cache: &Rc<RefCell<TextureLruCache>>,
    tx: &UnboundedSender<UiEvent>,
    ctx: &OmniPreviewCtx,
) {
    let is_image = clip.mime_type.starts_with("image/");
    let meta_lbl = gtk4::Label::new(Some(&format_clipboard_meta_text(
        is_image,
        clip.payload_len,
        clip.pinned,
        locale,
    )));
    meta_lbl.add_css_class("nd-overline");
    meta_lbl.set_halign(gtk4::Align::Start);
    preview_box.append(&meta_lbl);

    let transform_row = if is_image {
        render_clipboard_image_section(
            preview_box,
            clip,
            store,
            loaded_payload,
            locale,
            tex_cache,
            tx,
            ctx,
        )
    } else {
        render_clipboard_text_section(preview_box, clip, store, loaded_payload, locale, tx)
    };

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

// Mirrors render_clipboard_preview refs (8 args) for the image-preview sub-branch.
#[allow(clippy::too_many_arguments)]
fn render_clipboard_image_section(
    preview_box: &gtk4::Box,
    clip: &ClipboardSummary,
    store: Option<&StateStore>,
    loaded_payload: Option<&[u8]>,
    locale: UiLocale,
    tex_cache: &Rc<RefCell<TextureLruCache>>,
    tx: &UnboundedSender<UiEvent>,
    ctx: &OmniPreviewCtx,
) -> Option<gtk4::Box> {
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
    Some(row)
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
