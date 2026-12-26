//! Snippet expansion/CRUD and inline image OCR callbacks for `omniray/callbacks`.
//!
//! - **What this file owns**: `build_snippet_callbacks`, `build_image_ocr_callback`, and
//!   [`format_ocr_toast_label`].
//! - **Does NOT own**: Process signaling (`process_signal`) or filter/selection wiring
//!   (`filter_and_selection`).
//! - **Lifecycle safety**: Downgrades `search_entry`, `listbox`, and `preview_box` plus the
//!   self-callback slot before capturing inside closures and `spawn_future_local` continuations.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{OsdPayload, UiLocale};
use niridesk_sys::apps_and_store::{
    SnippetCommand, expand_snippet_now, remove_snippet_in, snippets_config_path, upsert_snippet_in,
};
use niridesk_sys::{StateStore, default_state_db_path};

use super::super::clipboard_ops::{
    INLINE_OCR_TIMEOUT, InlineOcrError, MAX_OCR_IMAGE_BYTES, run_inline_tesseract_ocr,
};
use super::super::list_rendering::{OmniPreviewCtx, render_preview_pane};
use super::super::query_engine::{OmniItem, effective_omni_mode};
use super::super::sanitize::sanitize_single_line;
use super::super::ImageOcrCallback;
use super::OmniCallbackWiring;
use crate::state::UiEvent;

/// Format a strictly single-language toast summary after inline clipboard image OCR completes.
pub(in super::super) fn format_ocr_toast_label(
    loc: UiLocale,
    char_cnt: usize,
    truncated: bool,
) -> String {
    match (loc, truncated) {
        (UiLocale::ZhCn, false) => format!("已提取并复制 {char_cnt} 字"),
        (UiLocale::ZhCn, true) => format!("已提取并复制前 {char_cnt} 字"),
        (UiLocale::EnUs, false) => format!("Extracted & copied {char_cnt} chars"),
        (UiLocale::EnUs, true) => format!("Extracted first {char_cnt} chars"),
    }
}

type SnippetCopyCb = Rc<dyn Fn(String, String)>;
type SnippetCmdCb = Rc<dyn Fn(SnippetCommand)>;

pub(super) fn build_snippet_callbacks(
    w: &OmniCallbackWiring<'_>,
) -> (SnippetCopyCb, SnippetCmdCb) {
    let on_snippet_copy: Rc<dyn Fn(String, String)> = {
        let clip_ref = Rc::clone(w.latest_clipboard_text);
        let loc_r = Rc::clone(w.locale);
        let tx_c = w.ui_tx.clone();
        Rc::new(move |key: String, template: String| {
            let expanded = expand_snippet_now(&template, clip_ref.borrow().as_deref());
            let clean_key = sanitize_single_line(&key);
            let label = match loc_r.get() {
                UiLocale::ZhCn => format!("已展开并复制片段 ;{clean_key}"),
                UiLocale::EnUs => format!("Copied snippet ;{clean_key}"),
            };
            let _ = tx_c.send(UiEvent::CopyTextAndClose {
                text: expanded,
                label,
            });
        })
    };

    let on_snippet_cmd: Rc<dyn Fn(SnippetCommand)> = {
        let cache_ref = Rc::clone(w.snippets_cache);
        let loc_r = Rc::clone(w.locale);
        let entry_weak = w.search_entry.downgrade();
        let tx_c = w.ui_tx.clone();
        Rc::new(move |cmd: SnippetCommand| {
            let path = snippets_config_path();
            let cache_done = Rc::clone(&cache_ref);
            let loc_done = Rc::clone(&loc_r);
            let entry_done = entry_weak.clone();
            let tx_done = tx_c.clone();
            glib::spawn_future_local(async move {
                let l = loc_done.get();
                match cmd {
                    SnippetCommand::Add { key, text } => {
                        let key_bg = key.clone();
                        let res = gio::spawn_blocking(move || upsert_snippet_in(&path, &key_bg, &text)).await;
                        let clean_key = sanitize_single_line(&key);
                        match res {
                            Ok(Ok(updated)) => {
                                *cache_done.borrow_mut() = Some(updated);
                                if let Some(entry_r) = entry_done.upgrade()
                                    && entry_r.text().trim().starts_with(';')
                                {
                                    entry_r.set_text(";");
                                }
                                let _ = tx_done.send(UiEvent::ShowOsd(OsdPayload::Custom {
                                    icon: "emblem-ok-symbolic".to_string(),
                                    label: match l {
                                        UiLocale::ZhCn => format!("已保存片段 ;{clean_key}"),
                                        UiLocale::EnUs => format!("Saved snippet ;{clean_key}"),
                                    },
                                    progress: None,
                                }));
                            }
                            Ok(Err(_)) | Err(_) => {
                                let _ = tx_done.send(UiEvent::ShowOsd(OsdPayload::Custom {
                                    icon: "dialog-warning-symbolic".to_string(),
                                    label: tr(l, "保存片段失败", "Failed to save snippet").to_string(),
                                    progress: None,
                                }));
                            }
                        }
                    }
                    SnippetCommand::Remove { key } => {
                        let key_bg = key.clone();
                        let res = gio::spawn_blocking(move || remove_snippet_in(&path, &key_bg)).await;
                        let clean_key = sanitize_single_line(&key);
                        match res {
                            Ok(Ok((updated, removed))) => {
                                *cache_done.borrow_mut() = Some(updated);
                                if let Some(entry_r) = entry_done.upgrade()
                                    && entry_r.text().trim().starts_with(';')
                                {
                                    entry_r.set_text(";");
                                }
                                let label = match (removed, l) {
                                    (true, UiLocale::ZhCn) => format!("已删除片段 ;{clean_key}"),
                                    (false, UiLocale::ZhCn) => format!("未找到片段 ;{clean_key}"),
                                    (true, UiLocale::EnUs) => format!("Removed snippet ;{clean_key}"),
                                    (false, UiLocale::EnUs) => format!("Snippet not found: ;{clean_key}"),
                                };
                                let _ = tx_done.send(UiEvent::ShowOsd(OsdPayload::Custom {
                                    icon: "user-trash-symbolic".to_string(),
                                    label,
                                    progress: None,
                                }));
                            }
                            Ok(Err(_)) | Err(_) => {
                                let _ = tx_done.send(UiEvent::ShowOsd(OsdPayload::Custom {
                                    icon: "dialog-warning-symbolic".to_string(),
                                    label: tr(l, "删除片段失败", "Failed to remove snippet").to_string(),
                                    progress: None,
                                }));
                            }
                        }
                    }
                }
            });
        })
    };

    (on_snippet_copy, on_snippet_cmd)
}

pub(super) fn build_image_ocr_callback(
    w: &OmniCallbackWiring<'_>,
    on_snippet_copy: &Rc<dyn Fn(String, String)>,
    on_snippet_cmd: &Rc<dyn Fn(SnippetCommand)>,
) -> (Rc<RefCell<Option<ImageOcrCallback>>>, ImageOcrCallback) {
    let self_ocr_slot: Rc<RefCell<Option<ImageOcrCallback>>> = Rc::new(RefCell::new(None));
    let ephemeral_mode = w.ephemeral_mode;
    let busy_ref = Rc::clone(w.ocr_busy_clip_id);
    let gen_ref = Rc::clone(w.ocr_gen);
    let img_bytes_ref = Rc::clone(w.selected_image_bytes);
    let loc_r = Rc::clone(w.locale);
    let lb_weak = w.listbox.downgrade();
    let items_r = Rc::clone(w.items);
    let prev_weak = w.preview_box.downgrade();
    let mode_r = Rc::clone(w.mode);
    let entry_weak = w.search_entry.downgrade();
    let tex_r = Rc::clone(w.tex_cache);
    let icon_r = Rc::clone(w.app_icon_cache);
    let rail_r = Rc::clone(w.current_rail_style);
    let armed_r = Rc::clone(w.sigkill_armed_pid);
    let on_sc = Rc::clone(on_snippet_copy);
    let on_scmd = Rc::clone(on_snippet_cmd);
    let tx_c = w.ui_tx.clone();
    let self_ocr_weak = Rc::downgrade(&self_ocr_slot);

    let cb: ImageOcrCallback = Rc::new(move |clip_id: i64| {
        if busy_ref.get().is_some() {
            return;
        }
        let l = loc_r.get();
        let cached_bytes = img_bytes_ref
            .borrow()
            .as_ref()
            .filter(|(id, _)| *id == clip_id)
            .map(|(_, b)| b.clone());
        let this_gen = gen_ref.get().wrapping_add(1);
        gen_ref.set(this_gen);
        busy_ref.set(Some(clip_id));

        if let (Some(ocr_rc), Some(lb_r), Some(prev_r), Some(entry_r)) = (
            self_ocr_weak.upgrade().and_then(|c| c.borrow().clone()),
            lb_weak.upgrade(),
            prev_weak.upgrade(),
            entry_weak.upgrade(),
        ) && let Some(row) = lb_r.selected_row()
            && let Ok(idx) = usize::try_from(row.index())
        {
            let borrowed = items_r.borrow();
            if let Some(item @ OmniItem::Clipboard(clip)) = borrowed.get(idx)
                && clip.id == clip_id
            {
                let ctx = OmniPreviewCtx {
                    current_rail_style: rail_r.get(),
                    sigkill_armed_pid: armed_r.get(),
                    ocr_busy_clip_id: Some(clip_id),
                    on_snippet_copy: Rc::clone(&on_sc),
                    on_snippet_cmd: Rc::clone(&on_scmd),
                    on_process_signal: Rc::new(|_, _, _| {}),
                    on_image_ocr: ocr_rc,
                };
                let raw_q = entry_r.text();
                let trimmed_q = raw_q.trim();
                let cached_slice = img_bytes_ref
                    .borrow()
                    .as_ref()
                    .filter(|(id, _)| *id == clip_id)
                    .map(|(_, b)| b.clone());
                render_preview_pane(
                    &prev_r,
                    Some(item),
                    None,
                    cached_slice.as_deref(),
                    effective_omni_mode(mode_r.get(), trimmed_q),
                    trimmed_q.is_empty(),
                    loc_r.get(),
                    &tex_r,
                    &icon_r.borrow(),
                    &tx_c,
                    &ctx,
                );
            }
        }

        let busy_done = Rc::clone(&busy_ref);
        let gen_done = Rc::clone(&gen_ref);
        let lb_done = lb_weak.clone();
        let items_done = Rc::clone(&items_r);
        let prev_done = prev_weak.clone();
        let mode_done = Rc::clone(&mode_r);
        let entry_done = entry_weak.clone();
        let loc_done = Rc::clone(&loc_r);
        let tex_done = Rc::clone(&tex_r);
        let icon_done = Rc::clone(&icon_r);
        let rail_done = Rc::clone(&rail_r);
        let armed_done = Rc::clone(&armed_r);
        let img_done = Rc::clone(&img_bytes_ref);
        let on_sc_done = Rc::clone(&on_sc);
        let on_scmd_done = Rc::clone(&on_scmd);
        let self_ocr_done = self_ocr_weak.clone();
        let tx_done = tx_c.clone();
        let pref_lang = if l.is_zh() { "chi_sim+eng" } else { "eng" };

        glib::spawn_future_local(async move {
            let ocr_res = gio::spawn_blocking(move || {
                let bytes = match cached_bytes {
                    Some(b) => b,
                    None if !ephemeral_mode => StateStore::open_wal(default_state_db_path())
                        .ok()
                        .and_then(|s| s.get_clipboard_payload(clip_id).ok().flatten())
                        .unwrap_or_default(),
                    None => Vec::new(),
                };
                if bytes.len() > MAX_OCR_IMAGE_BYTES {
                    return Err(InlineOcrError::PayloadTooLarge);
                }
                run_inline_tesseract_ocr(
                    &bytes,
                    Some(pref_lang),
                    None,
                    INLINE_OCR_TIMEOUT,
                )
            })
            .await;

            if gen_done.get() != this_gen {
                return;
            }
            busy_done.set(None);

            let cur_loc = loc_done.get();
            match ocr_res {
                Ok(Ok(outcome)) => {
                    if outcome.text.trim().is_empty() {
                        let _ = tx_done.send(UiEvent::ShowOsd(OsdPayload::Custom {
                            icon: "edit-find-symbolic".to_string(),
                            label: tr(
                                cur_loc,
                                "未在图像中识别到文字",
                                "No text detected in image",
                            )
                            .to_string(),
                            progress: None,
                        }));
                    } else {
                        let char_cnt = outcome.text.chars().count();
                        let toast_label =
                            format_ocr_toast_label(cur_loc, char_cnt, outcome.truncated);
                        let _ = tx_done.send(UiEvent::CopyPlainText {
                            text: outcome.text,
                            toast_label: Some(toast_label),
                        });
                    }
                }
                Ok(Err(InlineOcrError::MissingTool)) => {
                    let _ = tx_done.send(UiEvent::ShowOsd(OsdPayload::Custom {
                        icon: "dialog-warning-symbolic".to_string(),
                        label: tr(
                            cur_loc,
                            "未检测到 tesseract，请安装后重试",
                            "tesseract not found — install it to enable OCR",
                        )
                        .to_string(),
                        progress: None,
                    }));
                }
                Ok(Err(InlineOcrError::Timeout)) => {
                    let _ = tx_done.send(UiEvent::ShowOsd(OsdPayload::Custom {
                        icon: "dialog-warning-symbolic".to_string(),
                        label: tr(
                            cur_loc,
                            "文字识别超时，已中止",
                            "Text recognition timed out",
                        )
                        .to_string(),
                        progress: None,
                    }));
                }
                Ok(Err(InlineOcrError::PayloadTooLarge)) => {
                    let _ = tx_done.send(UiEvent::ShowOsd(OsdPayload::Custom {
                        icon: "dialog-warning-symbolic".to_string(),
                        label: tr(
                            cur_loc,
                            "图像过大，已跳过文字识别",
                            "Image too large for inline OCR",
                        )
                        .to_string(),
                        progress: None,
                    }));
                }
                Ok(Err(_)) | Err(_) => {
                    let _ = tx_done.send(UiEvent::ShowOsd(OsdPayload::Custom {
                        icon: "dialog-warning-symbolic".to_string(),
                        label: tr(
                            cur_loc,
                            "文字识别失败，请检查图像格式",
                            "Text recognition failed",
                        )
                        .to_string(),
                        progress: None,
                    }));
                }
            }

            if let (Some(ocr_rc), Some(lb_r), Some(prev_r), Some(entry_r)) = (
                self_ocr_done.upgrade().and_then(|c| c.borrow().clone()),
                lb_done.upgrade(),
                prev_done.upgrade(),
                entry_done.upgrade(),
            ) && let Some(row) = lb_r.selected_row()
                && let Ok(idx) = usize::try_from(row.index())
            {
                let borrowed = items_done.borrow();
                if let Some(item @ OmniItem::Clipboard(clip)) = borrowed.get(idx)
                    && clip.id == clip_id
                {
                    let ctx = OmniPreviewCtx {
                        current_rail_style: rail_done.get(),
                        sigkill_armed_pid: armed_done.get(),
                        ocr_busy_clip_id: None,
                        on_snippet_copy: Rc::clone(&on_sc_done),
                        on_snippet_cmd: Rc::clone(&on_scmd_done),
                        on_process_signal: Rc::new(|_, _, _| {}),
                        on_image_ocr: ocr_rc,
                    };
                    let raw_q = entry_r.text();
                    let trimmed_q = raw_q.trim();
                    let cached_slice = img_done
                        .borrow()
                        .as_ref()
                        .filter(|(id, _)| *id == clip_id)
                        .map(|(_, b)| b.clone());
                    render_preview_pane(
                        &prev_r,
                        Some(item),
                        None,
                        cached_slice.as_deref(),
                        effective_omni_mode(mode_done.get(), trimmed_q),
                        trimmed_q.is_empty(),
                        cur_loc,
                        &tex_done,
                        &icon_done.borrow(),
                        &tx_done,
                        &ctx,
                    );
                }
            }
        });
    });
    *self_ocr_slot.borrow_mut() = Some(Rc::clone(&cb));
    (self_ocr_slot, cb)
}
