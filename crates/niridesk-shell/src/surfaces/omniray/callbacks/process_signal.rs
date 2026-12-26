//! Two-step armed `SIGKILL` / `SIGTERM` process-signal callback for `omniray/callbacks`.
//!
//! - **What this file owns**: `build_process_signal_callback` with a `3 s` auto-disarm timer.
//! - **Does NOT own**: Snippet/OCR callbacks (`snippet_and_ocr`) or selection wiring
//!   (`filter_and_selection`).
//! - **Lifecycle safety**: Uses `Rc::downgrade` for the self-callback slot and `glib::WeakRef`
//!   for `listbox`, `preview_box`, and `search_entry` inside both the callback and disarm timer.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_ipc::{OsdPayload, ShellSurface, SurfaceAction, UiLocale};
use niridesk_sys::apps_and_store::SnippetCommand;

use super::super::list_rendering::{OmniPreviewCtx, render_preview_pane};
use super::super::query_engine::{OmniItem, effective_omni_mode};
use super::super::{ImageOcrCallback, ProcessSignalCallback};
use super::OmniCallbackWiring;
use crate::state::UiEvent;

/// Strip the canonical 17 Unicode Bidi/BOM/ZWSP format characters and ASCII/C1 controls from
/// external process names before displaying them inside OSD labels, collapsing whitespace first
/// so `\t`/`\n`/`\r` separate tokens cleanly instead of fusing them.
fn sanitize_process_label(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut pending_space = false;
    for ch in raw.chars() {
        if matches!(
            ch,
            '\u{061C}'
                | '\u{200B}'..='\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2060}'
                | '\u{2066}'..='\u{2069}'
                | '\u{FEFF}'
        ) {
            continue;
        }
        if ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if ch.is_control() {
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(ch);
    }
    out
}

pub(super) fn build_process_signal_callback(
    w: &OmniCallbackWiring<'_>,
    on_snippet_copy: &Rc<dyn Fn(String, String)>,
    on_snippet_cmd: &Rc<dyn Fn(SnippetCommand)>,
    on_image_ocr: &ImageOcrCallback,
) -> (
    Rc<RefCell<Option<ProcessSignalCallback>>>,
    ProcessSignalCallback,
) {
    let self_proc_sig_slot: Rc<RefCell<Option<ProcessSignalCallback>>> =
        Rc::new(RefCell::new(None));
    let armed_ref = Rc::clone(w.sigkill_armed_pid);
    let timer_ref = Rc::clone(w.sigkill_arm_timer);
    let loc_r = Rc::clone(w.locale);
    let lb_weak = w.listbox.downgrade();
    let items_r = Rc::clone(w.items);
    let prev_weak = w.preview_box.downgrade();
    let mode_r = Rc::clone(w.mode);
    let entry_weak = w.search_entry.downgrade();
    let tex_r = Rc::clone(w.tex_cache);
    let icon_r = Rc::clone(w.app_icon_cache);
    let rail_r = Rc::clone(w.current_rail_style);
    let busy_ocr_r = Rc::clone(w.ocr_busy_clip_id);
    let on_ocr_r = Rc::clone(on_image_ocr);
    let on_sc = Rc::clone(on_snippet_copy);
    let on_scmd = Rc::clone(on_snippet_cmd);
    let tx_c = w.ui_tx.clone();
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
            if let (Some(self_rc), Some(lb_r), Some(prev_r), Some(entry_r)) = (
                self_cb_weak.upgrade().and_then(|c| c.borrow().clone()),
                lb_weak.upgrade(),
                prev_weak.upgrade(),
                entry_weak.upgrade(),
            ) && let Some(row) = lb_r.selected_row()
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
            let lb_disarm = lb_weak.clone();
            let items_disarm = Rc::clone(&items_r);
            let prev_disarm = prev_weak.clone();
            let mode_disarm = Rc::clone(&mode_r);
            let entry_disarm = entry_weak.clone();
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
                    if let (Some(self_rc), Some(lb_r), Some(prev_r), Some(entry_r)) = (
                        self_cb_disarm.upgrade().and_then(|c| c.borrow().clone()),
                        lb_disarm.upgrade(),
                        prev_disarm.upgrade(),
                        entry_disarm.upgrade(),
                    ) && let Some(row) = lb_r.selected_row()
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
                            let raw_q = entry_r.text();
                            let trimmed_q = raw_q.trim();
                            render_preview_pane(
                                &prev_r,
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
            let clean_name = sanitize_process_label(&name_c);
            let display_name = if clean_name.is_empty() {
                match l {
                    UiLocale::ZhCn => "进程",
                    UiLocale::EnUs => "process",
                }
            } else {
                clean_name.as_str()
            };
            let label = match (ok, force_sigkill, l) {
                (true, false, UiLocale::ZhCn) => {
                    format!("已发送终止信号至 {display_name} ({pid})")
                }
                (true, true, UiLocale::ZhCn) => {
                    format!("已强制终止 {display_name} ({pid})")
                }
                (false, _, UiLocale::ZhCn) => {
                    format!("无法终止受保护或无权限进程 ({pid})")
                }
                (true, false, UiLocale::EnUs) => {
                    format!("Sent SIGTERM to {display_name} ({pid})")
                }
                (true, true, UiLocale::EnUs) => {
                    format!("Sent SIGKILL to {display_name} ({pid})")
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
    let timer_destroy = Rc::clone(w.sigkill_arm_timer);
    let armed_destroy = Rc::clone(w.sigkill_armed_pid);
    w.listbox.connect_destroy(move |_| {
        let prev = timer_destroy.borrow_mut().take();
        if let Some(src) = prev {
            src.remove();
        }
        armed_destroy.set(None);
    });
    (self_proc_sig_slot, cb)
}
