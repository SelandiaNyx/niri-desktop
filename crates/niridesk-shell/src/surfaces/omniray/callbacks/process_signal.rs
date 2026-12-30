//! Two-step armed `SIGKILL` / `SIGTERM` process-signal callback for `omniray/callbacks`.
//!
//! - **What this file owns**: `build_process_signal_callback` with a `3 s` auto-disarm timer.
//! - **Does NOT own**: Snippet/OCR callbacks (`snippet_and_ocr`) or selection wiring
//!   (`filter_and_selection`).
//! - **Lifecycle safety**: Uses `Rc::downgrade` for the self-callback slot and `glib::WeakRef`
//!   for `listbox`, `preview_box`, and `search_entry` inside both the callback and disarm timer.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use gtk4::prelude::*;
use niridesk_ipc::{OsdPayload, ShellSurface, SurfaceAction, UiLocale};
use niridesk_sys::apps_and_store::SnippetCommand;

use super::super::list_rendering::{OmniPreviewCtx, render_preview_pane};
use super::super::query_engine::{OmniItem, effective_omni_mode};
use super::super::{ImageOcrCallback, ProcessSignalCallback, SignalPrompt};
use super::OmniCallbackWiring;
use crate::state::UiEvent;
use crate::surfaces::omniray::sanitize::is_bidi_format_char;
use niridesk_sys::{TargetError, UserSignal};

/// Strip the canonical 17 Unicode Bidi/BOM/ZWSP format characters and ASCII/C1 controls from
/// external process names before displaying them inside OSD labels, collapsing whitespace first
/// so `\t`/`\n`/`\r` separate tokens cleanly instead of fusing them.
fn sanitize_process_label(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut pending_space = false;
    for ch in raw.chars() {
        if is_bidi_format_char(ch) {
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
    let armed_ref = Rc::clone(w.pending_signal);
    let timer_ref = Rc::clone(w.signal_timer);
    let loc_r = Rc::clone(w.locale);
    let lb_weak = w.listbox.downgrade();
    let items_r = Rc::clone(w.items);
    let prev_weak = w.preview_box.downgrade();
    let mode_r = Rc::clone(w.mode);
    let entry_weak = w.search_entry.downgrade();
    let processes = Rc::clone(w.processes);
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

    let selection = {
        let lb = lb_weak.clone();
        let entry = entry_weak.clone();
        let current = Rc::clone(&processes);
        let items = Rc::clone(&items_r);
        move || {
            let entry = entry.upgrade()?;
            if !entry.is_mapped() || !entry.is_sensitive() {
                return None;
            }
            let row = lb.upgrade()?.selected_row()?;
            let idx = usize::try_from(row.index()).ok()?;
            let selected = items.try_borrow().ok()?;
            match selected.get(idx)? {
                OmniItem::Process(proc) => proc
                    .target
                    .filter(|choice| current.current(choice.frame, &entry.text())),
                _ => None,
            }
        }
    };

    // One repaint path for arming and disarming. Re-fetch the selection after the
    // timer so old controls cannot reappear over a new search or another process.
    let tx_render = tx_c.clone();
    let loc_render = Rc::clone(&loc_r);
    let repaint = Rc::new(move |prompt: SignalPrompt, armed: bool| {
        let (Some(self_rc), Some(lb), Some(preview), Some(entry)) = (
            self_cb_weak
                .upgrade()
                .and_then(|slot| slot.borrow().clone()),
            lb_weak.upgrade(),
            prev_weak.upgrade(),
            entry_weak.upgrade(),
        ) else {
            return;
        };
        let Some(idx) = lb
            .selected_row()
            .and_then(|r| usize::try_from(r.index()).ok())
        else {
            return;
        };
        let item = items_r
            .try_borrow()
            .ok()
            .and_then(|items| items.get(idx).cloned());
        if !entry.is_mapped()
            || !processes.current(prompt.target.frame, &entry.text())
            || !matches!(&item, Some(OmniItem::Process(p)) if p.target == Some(prompt.target))
        {
            return;
        }
        let ctx = OmniPreviewCtx {
            current_rail_style: rail_r.get(),
            pending_signal: armed.then_some(prompt),
            ocr_busy_clip_id: busy_ocr_r.get(),
            on_snippet_copy: Rc::clone(&on_sc),
            on_snippet_cmd: Rc::clone(&on_scmd),
            on_process_signal: self_rc,
            on_image_ocr: Rc::clone(&on_ocr_r),
        };
        let query = entry.text();
        let query = query.trim();
        render_preview_pane(
            &preview,
            item.as_ref(),
            None,
            effective_omni_mode(mode_r.get(), query),
            query.is_empty(),
            loc_render.get(),
            &tex_r,
            &icon_r.borrow(),
            &tx_render,
            &ctx,
        );
    });

    let cb: ProcessSignalCallback = Rc::new(move |target, name, force_sigkill| {
        // A detached button may still have a queued click, even after
        // returning to the very same PID. Do not consume a newer prompt.
        if selection() != Some(target) {
            return;
        }
        let l = loc_r.get();
        let pid = target.identity.pid();
        if let Some(src) = timer_ref.borrow_mut().take() {
            src.remove();
        }
        let previous = armed_ref.take();
        if !previous.is_some_and(|p| p.matches(target, force_sigkill)) {
            let prompt = SignalPrompt {
                target,
                force: force_sigkill,
                armed_at: Instant::now(),
            };
            armed_ref.set(Some(prompt));
            repaint(prompt, true);
            let armed_c = Rc::clone(&armed_ref);
            let timer_c = Rc::clone(&timer_ref);
            let again = Rc::clone(&repaint);
            let src = glib::timeout_add_local_once(SignalPrompt::TTL, move || {
                *timer_c.borrow_mut() = None;
                if armed_c.get() == Some(prompt) {
                    armed_c.set(None);
                    again(prompt, false);
                }
            });
            *timer_ref.borrow_mut() = Some(src);
            return;
        }

        let _ = tx_c.send(UiEvent::Surface {
            surface: ShellSurface::Launcher,
            action: SurfaceAction::Close,
        });
        let tx_done = tx_c.clone();
        let name_c = name.clone();
        glib::spawn_future_local(async move {
            let res = gio::spawn_blocking(move || {
                target.identity.signal(if force_sigkill {
                    UserSignal::Kill
                } else {
                    UserSignal::Terminate
                })
            })
            .await;
            let ok = matches!(res, Ok(Ok(())));
            let stale = matches!(res, Ok(Err(TargetError::Changed | TargetError::Gone)));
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
                (false, _, _) if stale => niridesk_design::tr(
                    l,
                    "进程已退出或发生变化，请重新选择。",
                    "The process exited or changed. Select it again.",
                )
                .to_owned(),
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
    let timer_destroy = Rc::clone(w.signal_timer);
    let armed_destroy = Rc::clone(w.pending_signal);
    w.listbox.connect_destroy(move |_| {
        let prev = timer_destroy.borrow_mut().take();
        if let Some(src) = prev {
            src.remove();
        }
        armed_destroy.set(None);
    });
    (self_proc_sig_slot, cb)
}
