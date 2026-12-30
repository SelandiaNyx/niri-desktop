//! Shared action runtime context, WeakRef feedback dispatch, and Bidi-safe message formatting
//! for `task_manager::popover_actions`.
//!
//! - **Owns**: `ActionEnv` state bundle, status/toast/popover message publishing, Unicode
//!   Bidi/control-character sanitization for untrusted process names and backend error strings,
//!   and localized confirmation/result copy formatters.
//! - **Does NOT own**: Signal, priority, or affinity syscalls or GTK widget construction.
//! - **Safety**: Pure sanitization helpers (zero `unsafe`, zero panicking paths); popover label
//!   updates and detail reloads require a mapped root. A late completion
//!   asks the task card for one read, never for another mutation.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::glib::WeakRef;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use super::super::{
    ProcRefreshWeakSlot, action::Action, card_shell::invoke_weak_slot,
    popover_inspect::format_nice_value,
};
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

/// Maximum displayed character count (including trailing `'…'`) for backend error summaries.
pub(super) const ACTION_ERROR_MAX_CHARS: usize = 200;

/// Maximum displayed character count (including trailing `'…'`) for process names in dialogs.
pub(super) const ACTION_NAME_MAX_CHARS: usize = 80;

/// Shared cloned handles and gating primitives threaded into every popover action handler.
#[derive(Clone)]
pub(super) struct ActionEnv {
    pub(super) rt: StudioRuntime,
    pub(super) coord: DomainCoordinator,
    pub(super) generation: u64,
    pub(super) status_lbl: WeakRef<gtk4::Label>,
    pub(super) pop_msg_lbl: WeakRef<gtk4::Label>,
    pub(super) root_w: WeakRef<gtk4::Box>,
    pub(super) dirty_flag: Rc<Cell<bool>>,
    pub(super) refresh: ProcRefreshWeakSlot,
    pub(super) reload_detail: std::rc::Weak<dyn Fn()>,
    pub(super) op_busy: Rc<Cell<bool>>,
    pub(super) set_controls_sensitive: Rc<dyn Fn(bool)>,
    pub(super) target: niridesk_sys::ProcessTarget,
    pub(super) loc: UiLocale,
}

impl ActionEnv {
    /// Lock before opening a question. Keep only weak UI references in
    /// the cleanup path so rebuilding the popover cannot retain the view.
    pub(super) fn begin(&self) -> Option<Action> {
        if self.op_busy.get() {
            return None;
        }
        let root = self.root_w.upgrade()?;
        let action = Action::acquire(&self.rt, &self.coord, self.generation, &root, self.loc)?;
        self.op_busy.set(true);
        (self.set_controls_sensitive)(false);
        let busy = Rc::clone(&self.op_busy);
        let controls = Rc::clone(&self.set_controls_sensitive);
        Some(action.on_release(move || {
            busy.set(false);
            controls(true);
        }))
    }

    /// A closed popover can still have a live weak reference, but its
    /// last unmap already consumed the dirty flag. Route late results to
    /// the card, which independently checks generation and visibility.
    pub(super) fn publish_feedback(&self, msg: &str, readback: bool) {
        if let Some(lbl) = self.status_lbl.upgrade() {
            lbl.set_text(msg);
        }
        self.coord.toast(msg);
        if self.root_w.upgrade().is_some_and(|root| root.is_mapped()) {
            if readback {
                self.dirty_flag.set(true);
            }
            if let Some(pop_lbl) = self.pop_msg_lbl.upgrade() {
                pop_lbl.set_text(msg);
                pop_lbl.set_visible(true);
            }
            if readback && let Some(reload) = self.reload_detail.upgrade() {
                reload();
            }
        } else if readback {
            invoke_weak_slot(&self.refresh);
        }
    }
}

/// Re-export the canonical single-line Bidi/control sanitizer for GTK labels, dialogs, and toasts.
pub(super) use crate::domains::sanitize::sanitize_single_line as sanitize_action_text;

/// Sanitize a process display name for confirmation headings, falling back to `PID <pid>` when
/// stripping control/Bidi characters leaves nothing visible.
pub(super) fn sanitize_action_name(raw_name: &str, target_pid: i32) -> String {
    let cleaned = sanitize_action_text(raw_name, ACTION_NAME_MAX_CHARS);
    if cleaned.is_empty() {
        format!("PID {target_pid}")
    } else {
        cleaned
    }
}

fn sanitize_err_or_fallback(loc: UiLocale, raw_err: &str) -> String {
    let cleaned = sanitize_action_text(raw_err, ACTION_ERROR_MAX_CHARS);
    if cleaned.is_empty() {
        tr(loc, "未知错误", "unknown error").to_string()
    } else {
        cleaned
    }
}

pub(super) fn format_affinity_ok_msg(
    loc: UiLocale,
    target_pid: i32,
    label: &str,
    threads_ok: usize,
) -> String {
    let cleaned = sanitize_action_text(label, ACTION_NAME_MAX_CHARS);
    let safe_label = if cleaned.is_empty() {
        tr(loc, "所选核心", "selected CPUs")
    } else {
        cleaned.as_str()
    };
    match loc {
        UiLocale::ZhCn => {
            format!("已将进程 PID {target_pid} 绑定至 {safe_label}（作用于 {threads_ok} 个线程）。")
        }
        UiLocale::EnUs => {
            format!("Pinned PID {target_pid} to {safe_label} ({threads_ok} threads).")
        }
    }
}

pub(super) fn format_affinity_err_msg(loc: UiLocale, raw_err: &str) -> String {
    let err = sanitize_err_or_fallback(loc, raw_err);
    match loc {
        UiLocale::ZhCn => format!("即时 CPU 绑核失败：{err}"),
        UiLocale::EnUs => format!("Failed pinning CPU cores: {err}"),
    }
}

pub(super) fn format_renice_ok_msg(loc: UiLocale, target_pid: i32, target_nice: i32) -> String {
    let nice_str = format_nice_value(target_nice);
    match loc {
        UiLocale::ZhCn => format!("已将进程 PID {target_pid} 优先级设为 {nice_str}。"),
        UiLocale::EnUs => format!("Set PID {target_pid} nice priority to {nice_str}."),
    }
}

pub(super) fn format_renice_cancelled_msg(loc: UiLocale) -> String {
    tr(
        loc,
        "已取消授权，未调整进程优先级。",
        "Authorization cancelled. No priority change was made.",
    )
    .to_string()
}

pub(super) fn format_renice_err_msg(loc: UiLocale, raw_err: &str) -> String {
    let err = sanitize_err_or_fallback(loc, raw_err);
    match loc {
        UiLocale::ZhCn => format!("调整进程优先级失败：{err}"),
        UiLocale::EnUs => format!("Failed changing process priority: {err}"),
    }
}

pub(super) fn format_renice_scope(
    loc: UiLocale,
    total: usize,
    change: usize,
    raise: usize,
) -> String {
    tr(loc,
        "共 {total} 个线程，调整 {change} 个，其中 {raise} 个会提高优先级。需管理员授权。线程变化时将停止。",
        "This adjusts {change} of {total} thread priorities, raising {raise}. Administrator approval is required. Changes to the thread list cancel this request.")
        .replace("{total}", &total.to_string())
        .replace("{change}", &change.to_string())
        .replace("{raise}", &raise.to_string())
}

pub(super) fn format_renice_confirm_heading(
    loc: UiLocale,
    name: &str,
    target_pid: i32,
    target_nice: i32,
) -> String {
    let safe_name = sanitize_action_name(name, target_pid);
    let nice_str = format_nice_value(target_nice);
    match loc {
        UiLocale::ZhCn => {
            format!("将进程 {safe_name} (PID {target_pid}) 的优先级设为 {nice_str}？")
        }
        UiLocale::EnUs => {
            format!("Set the priority of {safe_name} (PID {target_pid}) to {nice_str}?")
        }
    }
}

pub(super) fn format_state_ok_msg(loc: UiLocale, target_pid: i32, suspend: bool) -> String {
    match (suspend, loc) {
        (true, UiLocale::ZhCn) => format!("已暂停进程 PID {target_pid}。"),
        (true, UiLocale::EnUs) => format!("Suspended PID {target_pid} (SIGSTOP)."),
        (false, UiLocale::ZhCn) => format!("已恢复进程 PID {target_pid}。"),
        (false, UiLocale::EnUs) => format!("Resumed PID {target_pid} (SIGCONT)."),
    }
}

pub(super) fn format_state_err_msg(loc: UiLocale, raw_err: &str) -> String {
    let err = sanitize_err_or_fallback(loc, raw_err);
    match loc {
        UiLocale::ZhCn => format!("进程状态切换失败：{err}"),
        UiLocale::EnUs => format!("Failed updating process state: {err}"),
    }
}

pub(super) fn format_pause_confirm_heading(loc: UiLocale, name: &str, target_pid: i32) -> String {
    let safe_name = sanitize_action_name(name, target_pid);
    match loc {
        UiLocale::ZhCn => format!("暂停进程 {safe_name} (PID {target_pid})？"),
        UiLocale::EnUs => format!("Pause {safe_name} (PID {target_pid})?"),
    }
}

pub(super) fn format_kill_ok_msg(loc: UiLocale, target_pid: i32) -> String {
    match loc {
        UiLocale::ZhCn => format!("已向进程 PID {target_pid} 发送强制终止信号。"),
        UiLocale::EnUs => format!("Force killed PID {target_pid} (SIGKILL)."),
    }
}

pub(super) fn format_kill_err_msg(loc: UiLocale, raw_err: &str) -> String {
    let err = sanitize_err_or_fallback(loc, raw_err);
    match loc {
        UiLocale::ZhCn => format!("强制终止进程失败：{err}"),
        UiLocale::EnUs => format!("Failed force killing process: {err}"),
    }
}

pub(super) fn format_kill_confirm_heading(loc: UiLocale, name: &str, target_pid: i32) -> String {
    let safe_name = sanitize_action_name(name, target_pid);
    match loc {
        UiLocale::ZhCn => format!("强制终止进程 {safe_name} (PID {target_pid})？"),
        UiLocale::EnUs => format!("Force kill {safe_name} (PID {target_pid})?"),
    }
}
