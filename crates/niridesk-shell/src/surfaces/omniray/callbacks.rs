//! Shared action callbacks (snippet expansion/CRUD, inline image OCR, armed process signaling)
//! and Clipboard category filter / debounced row-selection preview wiring for `OmniRaySurface`.
//!
//! - **Owns**: `OmniRayCallbacks` and `build_omniray_callbacks`.
//! - **Does NOT own**: Widget chrome (`ui_chrome.rs`) or keyboard/pointer controllers (`controllers.rs`).
//! - **Lifecycle invariant**: Uses weak self-slots (`self_ocr_slot`, `self_proc_sig_slot`) so disarm
//!   timers and async OCR completion never create strong `Rc` reference cycles.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{OsdPayload, RailStyle, ShellSurface, SurfaceAction, UiLocale};
use niridesk_sys::apps_and_store::{
    SnippetCommand, SnippetEntry, expand_snippet_now, remove_snippet_in, snippets_config_path,
    upsert_snippet_in,
};
use niridesk_sys::db::ClipboardCategory;
use niridesk_sys::{DesktopAppEntry, StateStore, default_state_db_path};
use tokio::sync::mpsc::UnboundedSender;

use super::clipboard_ops::{
    INLINE_OCR_TIMEOUT, InlineOcrError, MAX_OCR_IMAGE_BYTES, run_inline_tesseract_ocr,
};
use super::input_handlers::should_debounce_preview;
use super::list_rendering::{OmniPreviewCtx, populate_omni_listbox, render_preview_pane};
use super::query_engine::{
    BoundedIconCache, MAX_DISPLAY_RESULTS, OmniItem, TextureLruCache, effective_omni_mode,
    filter_clipboard_summaries,
};
use super::{
    ClipSummariesCache, ImageOcrCallback, OmniRenderKey, ProcessSignalCallback, SelectedImageBytes,
};
use crate::state::{OmniMode, UiEvent, now_epoch_ms};

pub(super) struct OmniRayCallbacks {
    pub preview_ctx_base: OmniPreviewCtx,
    pub self_ocr_slot: Rc<RefCell<Option<ImageOcrCallback>>>,
    pub self_proc_sig_slot: Rc<RefCell<Option<ProcessSignalCallback>>>,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_omniray_callbacks(
    ephemeral_mode: bool,
    mode: &Rc<Cell<OmniMode>>,
    clip_category: &Rc<Cell<ClipboardCategory>>,
    clip_filter_buttons: &[gtk4::Button; 5],
    clip_summaries_cache: &ClipSummariesCache,
    selected_image_bytes: &SelectedImageBytes,
    ocr_busy_clip_id: &Rc<Cell<Option<i64>>>,
    ocr_gen: &Rc<Cell<u64>>,
    search_entry: &gtk4::Entry,
    listbox: &gtk4::ListBox,
    preview_box: &gtk4::Box,
    items: &Rc<RefCell<Vec<OmniItem>>>,
    locale: &Rc<Cell<UiLocale>>,
    current_rail_style: &Rc<Cell<RailStyle>>,
    snippets_cache: &Rc<RefCell<Option<Vec<SnippetEntry>>>>,
    latest_clipboard_text: &Rc<RefCell<Option<String>>>,
    sigkill_armed_pid: &Rc<Cell<Option<i32>>>,
    sigkill_arm_timer: &Rc<RefCell<Option<glib::SourceId>>>,
    tex_cache: &Rc<RefCell<TextureLruCache>>,
    app_icon_cache: &Rc<RefCell<BoundedIconCache<gdk4::Texture>>>,
    preview_debounce_timer: &Rc<RefCell<Option<glib::SourceId>>>,
    last_render_key: &Rc<RefCell<Option<OmniRenderKey>>>,
    ui_tx: &UnboundedSender<UiEvent>,
) -> OmniRayCallbacks {
    // Shared main-loop callbacks for local power-mode actions (snippets & process signaling)
    let on_snippet_copy: Rc<dyn Fn(String, String)> = {
        let clip_ref = Rc::clone(latest_clipboard_text);
        let loc_r = Rc::clone(locale);
        let tx_c = ui_tx.clone();
        Rc::new(move |key: String, template: String| {
            let expanded = expand_snippet_now(&template, clip_ref.borrow().as_deref());
            let label = match loc_r.get() {
                UiLocale::ZhCn => format!("已展开并复制片段 ;{key}"),
                UiLocale::EnUs => format!("Copied snippet ;{key}"),
            };
            let _ = tx_c.send(UiEvent::CopyTextAndClose {
                text: expanded,
                label,
            });
        })
    };

    let on_snippet_cmd: Rc<dyn Fn(SnippetCommand)> = {
        let cache_ref = Rc::clone(snippets_cache);
        let loc_r = Rc::clone(locale);
        let entry_r = search_entry.clone();
        let tx_c = ui_tx.clone();
        Rc::new(move |cmd: SnippetCommand| {
            let path = snippets_config_path();
            let l = loc_r.get();
            match cmd {
                SnippetCommand::Add { key, text } => match upsert_snippet_in(&path, &key, &text) {
                    Ok(updated) => {
                        *cache_ref.borrow_mut() = Some(updated);
                        entry_r.set_text(";");
                        let _ = tx_c.send(UiEvent::ShowOsd(OsdPayload::Custom {
                            icon: "emblem-ok-symbolic".to_string(),
                            label: match l {
                                UiLocale::ZhCn => format!("已保存片段 ;{key}"),
                                UiLocale::EnUs => format!("Saved snippet ;{key}"),
                            },
                            progress: None,
                        }));
                    }
                    Err(_) => {
                        let _ = tx_c.send(UiEvent::ShowOsd(OsdPayload::Custom {
                            icon: "dialog-warning-symbolic".to_string(),
                            label: tr(l, "保存片段失败", "Failed to save snippet").to_string(),
                            progress: None,
                        }));
                    }
                },
                SnippetCommand::Remove { key } => match remove_snippet_in(&path, &key) {
                    Ok((updated, removed)) => {
                        *cache_ref.borrow_mut() = Some(updated);
                        entry_r.set_text(";");
                        let label = match (removed, l) {
                            (true, UiLocale::ZhCn) => format!("已删除片段 ;{key}"),
                            (false, UiLocale::ZhCn) => format!("未找到片段 ;{key}"),
                            (true, UiLocale::EnUs) => format!("Removed snippet ;{key}"),
                            (false, UiLocale::EnUs) => format!("Snippet not found: ;{key}"),
                        };
                        let _ = tx_c.send(UiEvent::ShowOsd(OsdPayload::Custom {
                            icon: "user-trash-symbolic".to_string(),
                            label,
                            progress: None,
                        }));
                    }
                    Err(_) => {
                        let _ = tx_c.send(UiEvent::ShowOsd(OsdPayload::Custom {
                            icon: "dialog-warning-symbolic".to_string(),
                            label: tr(l, "删除片段失败", "Failed to remove snippet").to_string(),
                            progress: None,
                        }));
                    }
                },
            }
        })
    };

    let self_ocr_slot: Rc<RefCell<Option<ImageOcrCallback>>> = Rc::new(RefCell::new(None));
    let on_image_ocr: ImageOcrCallback = {
        let busy_ref = Rc::clone(ocr_busy_clip_id);
        let gen_ref = Rc::clone(ocr_gen);
        let img_bytes_ref = Rc::clone(selected_image_bytes);
        let loc_r = Rc::clone(locale);
        let lb_r = listbox.clone();
        let items_r = Rc::clone(items);
        let prev_r = preview_box.clone();
        let mode_r = Rc::clone(mode);
        let entry_r = search_entry.clone();
        let tex_r = Rc::clone(tex_cache);
        let icon_r = Rc::clone(app_icon_cache);
        let rail_r = Rc::clone(current_rail_style);
        let armed_r = Rc::clone(sigkill_armed_pid);
        let on_sc = Rc::clone(&on_snippet_copy);
        let on_scmd = Rc::clone(&on_snippet_cmd);
        let tx_c = ui_tx.clone();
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

            let rerender_selected = |busy_id: Option<i64>| {
                let Some(ocr_rc) = self_ocr_weak.upgrade().and_then(|c| c.borrow().clone()) else {
                    return;
                };
                let Some(row) = lb_r.selected_row() else {
                    return;
                };
                let Ok(idx) = usize::try_from(row.index()) else {
                    return;
                };
                let borrowed = items_r.borrow();
                let Some(item @ OmniItem::Clipboard(clip)) = borrowed.get(idx) else {
                    return;
                };
                if clip.id != clip_id {
                    return;
                }
                let ctx = OmniPreviewCtx {
                    current_rail_style: rail_r.get(),
                    sigkill_armed_pid: armed_r.get(),
                    ocr_busy_clip_id: busy_id,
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
            };

            rerender_selected(Some(clip_id));

            let busy_done = Rc::clone(&busy_ref);
            let gen_done = Rc::clone(&gen_ref);
            let lb_done = lb_r.clone();
            let items_done = Rc::clone(&items_r);
            let prev_done = prev_r.clone();
            let mode_done = Rc::clone(&mode_r);
            let entry_done = entry_r.clone();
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
                            let toast_label = match (cur_loc, outcome.truncated) {
                                (UiLocale::ZhCn, false) => {
                                    format!("已提取并复制 {char_cnt} 字")
                                }
                                (UiLocale::ZhCn, true) => {
                                    format!("已提取并复制前 {char_cnt} 字")
                                }
                                (UiLocale::EnUs, false) => {
                                    format!("Extracted & copied {char_cnt} chars")
                                }
                                (UiLocale::EnUs, true) => {
                                    format!("Extracted first {char_cnt} chars")
                                }
                            };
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

                if let Some(ocr_rc) = self_ocr_done.upgrade().and_then(|c| c.borrow().clone())
                    && let Some(row) = lb_done.selected_row()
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
                        let raw_q = entry_done.text();
                        let trimmed_q = raw_q.trim();
                        let cached_slice = img_done
                            .borrow()
                            .as_ref()
                            .filter(|(id, _)| *id == clip_id)
                            .map(|(_, b)| b.clone());
                        render_preview_pane(
                            &prev_done,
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
        cb
    };

    let self_proc_sig_slot: Rc<RefCell<Option<ProcessSignalCallback>>> =
        Rc::new(RefCell::new(None));
    let on_process_signal: Rc<dyn Fn(i32, String, bool)> = {
        let armed_ref = Rc::clone(sigkill_armed_pid);
        let timer_ref = Rc::clone(sigkill_arm_timer);
        let loc_r = Rc::clone(locale);
        let lb_r = listbox.clone();
        let items_r = Rc::clone(items);
        let prev_r = preview_box.clone();
        let mode_r = Rc::clone(mode);
        let entry_r = search_entry.clone();
        let tex_r = Rc::clone(tex_cache);
        let icon_r = Rc::clone(app_icon_cache);
        let rail_r = Rc::clone(current_rail_style);
        let busy_ocr_r = Rc::clone(ocr_busy_clip_id);
        let on_ocr_r = Rc::clone(&on_image_ocr);
        let on_sc = Rc::clone(&on_snippet_copy);
        let on_scmd = Rc::clone(&on_snippet_cmd);
        let tx_c = ui_tx.clone();
        // Weak self-reference backed by `OmniRaySurface::_self_proc_sig_slot` so disarm
        // timer can re-render the preview pane without creating a strong reference cycle.
        let self_cb_weak = Rc::downgrade(&self_proc_sig_slot);

        let cb: ProcessSignalCallback = Rc::new(move |pid, name, force_sigkill| {
            let l = loc_r.get();
            if force_sigkill && armed_ref.get() != Some(pid) {
                if let Some(src) = timer_ref.borrow_mut().take() {
                    src.remove();
                }
                armed_ref.set(Some(pid));
                // Re-render current preview button immediately to show armed confirmation.
                if let Some(self_rc) = self_cb_weak.upgrade().and_then(|c| c.borrow().clone())
                    && let Some(row) = lb_r.selected_row()
                    && let Ok(idx) = usize::try_from(row.index())
                {
                    let ctx = OmniPreviewCtx {
                        current_rail_style: rail_r.get(),
                        sigkill_armed_pid: Some(pid),
                        ocr_busy_clip_id: busy_ocr_r.get(),
                        on_snippet_copy: Rc::clone(&on_sc),
                        on_snippet_cmd: Rc::clone(&on_scmd),
                        on_process_signal: self_rc,
                        on_image_ocr: Rc::clone(&on_ocr_r),
                    };
                    let borrowed = items_r.borrow();
                    let raw_q = entry_r.text();
                    let trimmed_q = raw_q.trim();
                    render_preview_pane(
                        &prev_r,
                        borrowed.get(idx),
                        None,
                        None,
                        effective_omni_mode(mode_r.get(), trimmed_q),
                        trimmed_q.is_empty(),
                        l,
                        &tex_r,
                        &icon_r.borrow(),
                        &tx_c,
                        &ctx,
                    );
                }
                let armed_c = Rc::clone(&armed_ref);
                let timer_c = Rc::clone(&timer_ref);
                let self_cb_disarm = self_cb_weak.clone();
                let lb_disarm = lb_r.clone();
                let items_disarm = Rc::clone(&items_r);
                let prev_disarm = prev_r.clone();
                let mode_disarm = Rc::clone(&mode_r);
                let entry_disarm = entry_r.clone();
                let loc_disarm = Rc::clone(&loc_r);
                let tex_disarm = Rc::clone(&tex_r);
                let icon_disarm = Rc::clone(&icon_r);
                let rail_disarm = Rc::clone(&rail_r);
                let busy_ocr_disarm = Rc::clone(&busy_ocr_r);
                let on_ocr_disarm = Rc::clone(&on_ocr_r);
                let on_sc_disarm = Rc::clone(&on_sc);
                let on_scmd_disarm = Rc::clone(&on_scmd);
                let tx_disarm = tx_c.clone();
                let src = glib::timeout_add_local_once(Duration::from_secs(3), move || {
                    *timer_c.borrow_mut() = None;
                    if armed_c.get() == Some(pid) {
                        armed_c.set(None);
                        if let Some(self_rc) =
                            self_cb_disarm.upgrade().and_then(|c| c.borrow().clone())
                            && let Some(row) = lb_disarm.selected_row()
                            && let Ok(idx) = usize::try_from(row.index())
                        {
                            let borrowed = items_disarm.borrow();
                            if let Some(item @ OmniItem::Process(p)) = borrowed.get(idx)
                                && p.pid == pid
                            {
                                let ctx = OmniPreviewCtx {
                                    current_rail_style: rail_disarm.get(),
                                    sigkill_armed_pid: None,
                                    ocr_busy_clip_id: busy_ocr_disarm.get(),
                                    on_snippet_copy: Rc::clone(&on_sc_disarm),
                                    on_snippet_cmd: Rc::clone(&on_scmd_disarm),
                                    on_process_signal: self_rc,
                                    on_image_ocr: Rc::clone(&on_ocr_disarm),
                                };
                                let raw_q = entry_disarm.text();
                                let trimmed_q = raw_q.trim();
                                render_preview_pane(
                                    &prev_disarm,
                                    Some(item),
                                    None,
                                    None,
                                    effective_omni_mode(mode_disarm.get(), trimmed_q),
                                    trimmed_q.is_empty(),
                                    loc_disarm.get(),
                                    &tex_disarm,
                                    &icon_disarm.borrow(),
                                    &tx_disarm,
                                    &ctx,
                                );
                            }
                        }
                    }
                });
                *timer_ref.borrow_mut() = Some(src);
                return;
            }

            if let Some(src) = timer_ref.borrow_mut().take() {
                src.remove();
            }
            armed_ref.set(None);

            let _ = tx_c.send(UiEvent::Surface {
                surface: ShellSurface::Launcher,
                action: SurfaceAction::Close,
            });
            let tx_done = tx_c.clone();
            let name_c = name.clone();
            glib::spawn_future_local(async move {
                let res = gio::spawn_blocking(move || {
                    niridesk_sys::system_ops::terminate_user_process(pid, force_sigkill)
                })
                .await;
                let ok = matches!(res, Ok(Ok(())));
                let label = match (ok, force_sigkill, l) {
                    (true, false, UiLocale::ZhCn) => {
                        format!("已发送终止信号至 {name_c} ({pid})")
                    }
                    (true, true, UiLocale::ZhCn) => {
                        format!("已强制终止 {name_c} ({pid})")
                    }
                    (false, _, UiLocale::ZhCn) => {
                        format!("无法终止受保护或无权限进程 ({pid})")
                    }
                    (true, false, UiLocale::EnUs) => {
                        format!("Sent SIGTERM to {name_c} ({pid})")
                    }
                    (true, true, UiLocale::EnUs) => {
                        format!("Sent SIGKILL to {name_c} ({pid})")
                    }
                    (false, _, UiLocale::EnUs) => {
                        format!("Refused or failed to signal PID {pid}")
                    }
                };
                let _ = tx_done.send(UiEvent::ShowOsd(OsdPayload::Custom {
                    icon: if ok {
                        "utilities-system-monitor-symbolic".to_string()
                    } else {
                        "dialog-warning-symbolic".to_string()
                    },
                    label,
                    progress: None,
                }));
            });
        });
        *self_proc_sig_slot.borrow_mut() = Some(Rc::clone(&cb));
        cb
    };

    let preview_ctx_base = OmniPreviewCtx {
        current_rail_style: current_rail_style.get(),
        sigkill_armed_pid: None,
        ocr_busy_clip_id: None,
        on_snippet_copy,
        on_snippet_cmd,
        on_process_signal,
        on_image_ocr,
    };

    // Wire Clipboard 2.0 category filter pills (0 DB queries; filters cached summaries in memory)
    for (idx, cat) in ClipboardCategory::ALL.into_iter().enumerate() {
        let cat_cell = Rc::clone(clip_category);
        let btns = clip_filter_buttons.clone();
        let cache_rc = Rc::clone(clip_summaries_cache);
        let render_key_rc = Rc::clone(last_render_key);
        let lb_c = listbox.clone();
        let prev_c = preview_box.clone();
        let items_c = Rc::clone(items);
        let entry_c = search_entry.clone();
        let loc_c = Rc::clone(locale);
        let tex_c = Rc::clone(tex_cache);
        let icons_c = Rc::clone(app_icon_cache);
        let rail_c = Rc::clone(current_rail_style);
        let armed_c = Rc::clone(sigkill_armed_pid);
        let ocr_busy_c = Rc::clone(ocr_busy_clip_id);
        let img_bytes_c = Rc::clone(selected_image_bytes);
        let ctx_c = preview_ctx_base.clone();
        let tx_c = ui_tx.clone();
        clip_filter_buttons[idx].connect_clicked(move |_| {
            cat_cell.set(cat);
            for (bi, m_cat) in ClipboardCategory::ALL.into_iter().enumerate() {
                if m_cat == cat {
                    btns[bi].add_css_class("active");
                } else {
                    btns[bi].remove_css_class("active");
                }
            }
            *render_key_rc.borrow_mut() = None;
            let Some((_, ref cached_rows)) = *cache_rc.borrow() else {
                return;
            };
            let raw_q = entry_c.text();
            let q_str = raw_q.trim();
            let next_items: Vec<OmniItem> = filter_clipboard_summaries(
                cached_rows,
                q_str,
                cat,
                MAX_DISPLAY_RESULTS,
            )
            .into_iter()
            .map(OmniItem::Clipboard)
            .collect();
            let l = loc_c.get();
            let empty_apps: Vec<DesktopAppEntry> = Vec::new();
            let app_icons = icons_c.borrow();
            populate_omni_listbox(
                &lb_c,
                &next_items,
                &empty_apps,
                &app_icons,
                l,
                now_epoch_ms(),
                armed_c.get(),
                &tx_c,
            );
            *items_c.borrow_mut() = next_items;
            *img_bytes_c.borrow_mut() = None;
            let borrowed = items_c.borrow();
            if let Some(first_row) = lb_c.row_at_index(0) {
                lb_c.select_row(Some(&first_row));
            }
            let mut ctx = ctx_c.clone();
            ctx.current_rail_style = rail_c.get();
            ctx.sigkill_armed_pid = armed_c.get();
            ctx.ocr_busy_clip_id = ocr_busy_c.get();
            render_preview_pane(
                &prev_c,
                borrowed.first(),
                None,
                None,
                OmniMode::Clipboard,
                q_str.is_empty(),
                l,
                &tex_c,
                &app_icons,
                &tx_c,
                &ctx,
            );
        });
    }

    // Wire row selection -> immediate Live Preview for lightweight items (`>`, Studio settings,
    // apps, windows, calc) so clicking a preview footer button never lags behind selection, and
    // 40ms debounce only for clipboard history payloads/textures.
    {
        let listbox_c = listbox.clone();
        let items_ref = Rc::clone(items);
        let loc_ref = Rc::clone(locale);
        let mode_ref = Rc::clone(mode);
        let entry_ref = search_entry.clone();
        let prev_ref = preview_box.clone();
        let cache_ref = Rc::clone(tex_cache);
        let icon_cache_ref = Rc::clone(app_icon_cache);
        let timer_slot = Rc::clone(preview_debounce_timer);
        let rail_ref = Rc::clone(current_rail_style);
        let armed_ref = Rc::clone(sigkill_armed_pid);
        let ocr_busy_ref = Rc::clone(ocr_busy_clip_id);
        let img_bytes_ref = Rc::clone(selected_image_bytes);
        let ctx_base = preview_ctx_base.clone();
        let tx = ui_tx.clone();
        listbox.connect_row_selected(move |_, row| {
            if let Some(prev_src) = timer_slot.borrow_mut().take() {
                prev_src.remove();
            }
            let idx = row.and_then(|r| usize::try_from(r.index()).ok());
            let (debounce, selected_img_id) = {
                let borrowed = items_ref.borrow();
                let selected = idx.and_then(|i| borrowed.get(i));
                let img_id = match selected {
                    Some(OmniItem::Clipboard(c)) if c.mime_type.starts_with("image/") => {
                        Some(c.id)
                    }
                    _ => None,
                };
                (should_debounce_preview(selected), img_id)
            };
            if img_bytes_ref
                .borrow()
                .as_ref()
                .is_some_and(|(id, _)| Some(*id) != selected_img_id)
            {
                *img_bytes_ref.borrow_mut() = None;
            }
            if !debounce {
                let borrowed = items_ref.borrow();
                let selected = idx.and_then(|i| borrowed.get(i));
                let raw_q = entry_ref.text();
                let trimmed_q = raw_q.trim();
                let eff_mode = effective_omni_mode(mode_ref.get(), trimmed_q);
                let mut ctx = ctx_base.clone();
                ctx.current_rail_style = rail_ref.get();
                ctx.sigkill_armed_pid = armed_ref.get();
                ctx.ocr_busy_clip_id = ocr_busy_ref.get();
                render_preview_pane(
                    &prev_ref,
                    selected,
                    None,
                    None,
                    eff_mode,
                    trimmed_q.is_empty(),
                    loc_ref.get(),
                    &cache_ref,
                    &icon_cache_ref.borrow(),
                    &tx,
                    &ctx,
                );
                return;
            }
            let lb = listbox_c.clone();
            let items_c = Rc::clone(&items_ref);
            let loc_c = Rc::clone(&loc_ref);
            let mode_c = Rc::clone(&mode_ref);
            let entry_c = entry_ref.clone();
            let prev_c = prev_ref.clone();
            let cache_c = Rc::clone(&cache_ref);
            let icons_c = Rc::clone(&icon_cache_ref);
            let timer_c = Rc::clone(&timer_slot);
            let rail_c = Rc::clone(&rail_ref);
            let armed_c = Rc::clone(&armed_ref);
            let ocr_busy_c = Rc::clone(&ocr_busy_ref);
            let img_bytes_c = Rc::clone(&img_bytes_ref);
            let ctx_c = ctx_base.clone();
            let tx_c = tx.clone();
            let src = glib::timeout_add_local_once(Duration::from_millis(40), move || {
                *timer_c.borrow_mut() = None;
                let idx = lb
                    .selected_row()
                    .and_then(|r| usize::try_from(r.index()).ok());
                let borrowed = items_c.borrow();
                let selected = idx.and_then(|i| borrowed.get(i));
                let raw_q = entry_c.text();
                let trimmed_q = raw_q.trim();
                let eff_mode = effective_omni_mode(mode_c.get(), trimmed_q);
                let mut ctx = ctx_c.clone();
                ctx.current_rail_style = rail_c.get();
                ctx.sigkill_armed_pid = armed_c.get();
                ctx.ocr_busy_clip_id = ocr_busy_c.get();
                let cached_bytes = match selected {
                    Some(OmniItem::Clipboard(c)) => img_bytes_c
                        .borrow()
                        .as_ref()
                        .filter(|(id, _)| *id == c.id)
                        .map(|(_, b)| b.clone()),
                    _ => None,
                };
                render_preview_pane(
                    &prev_c,
                    selected,
                    None,
                    cached_bytes.as_deref(),
                    eff_mode,
                    trimmed_q.is_empty(),
                    loc_c.get(),
                    &cache_c,
                    &icons_c.borrow(),
                    &tx_c,
                    &ctx,
                );
            });
            *timer_slot.borrow_mut() = Some(src);
        });
    }

    OmniRayCallbacks {
        preview_ctx_base,
        self_ocr_slot,
        self_proc_sig_slot,
    }
}
