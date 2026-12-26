//! Shared action runtime context, WeakRef feedback dispatch, and Bidi-safe message formatting
//! for `task_manager::popover_actions`.
//!
//! - **Owns**: `ActionEnv` state bundle, status/toast/popover message publishing, Unicode
//!   Bidi/control-character sanitization for untrusted process names and backend error strings,
//!   and localized confirmation/result copy formatters.
//! - **Does NOT own**: Signal, priority, or affinity syscalls or GTK widget construction.
//! - **Safety**: Pure sanitization helpers (zero `unsafe`, zero panicking paths); popover label
//!   updates and detail reloads are strictly gated on `root_w.upgrade()`.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::glib::WeakRef;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use super::super::popover_inspect::format_nice_value;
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
    pub(super) status_lbl: WeakRef<gtk4::Label>,
    pub(super) pop_msg_lbl: WeakRef<gtk4::Label>,
    pub(super) root_w: WeakRef<gtk4::Box>,
    pub(super) dirty_flag: Rc<Cell<bool>>,
    pub(super) reload_detail: Rc<dyn Fn()>,
    pub(super) op_busy: Rc<Cell<bool>>,
    pub(super) set_controls_sensitive: Rc<dyn Fn(bool)>,
    pub(super) target_pid: i32,
    pub(super) loc: UiLocale,
}

impl ActionEnv {
    /// Publish feedback to the main status bar and toast, and mirror it into the popover message
    /// label if the popover root is still alive. Optionally triggers a detail reload.
    /// Returns `true` when the popover root was still alive.
    pub(super) fn publish_feedback(&self, msg: &str, reload_if_alive: bool) -> bool {
        if let Some(lbl) = self.status_lbl.upgrade() {
            lbl.set_text(msg);
        }
        self.coord.toast(msg);
        if self.root_w.upgrade().is_some() {
            if let Some(pop_lbl) = self.pop_msg_lbl.upgrade() {
                pop_lbl.set_text(msg);
                pop_lbl.set_visible(true);
            }
            if reload_if_alive {
                (self.reload_detail)();
            }
            true
        } else {
            false
        }
    }
}

/// Returns `true` for Unicode Bidi overrides, isolates, marks, and invisible format characters
/// that could spoof visual order or inject hidden tokens inside GTK dialogs, labels, or toasts.
const fn is_bidi_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Sanitize untrusted display text for single-line GTK labels, dialogs, and toast banners.
///
/// Collapses `\r`, `\n`, `\t`, and non-control whitespace BEFORE checking `char::is_control()`
/// so line breaks and tabs stay word separators, strips Unicode Bidi format characters and
/// remaining control characters, trims edges, and truncates to `max_chars` ending with `'…'`.
pub(super) fn sanitize_action_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }

    let mut cleaned = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut out_len = 0_usize;
    let mut prev_space = true;
    let mut truncated = false;

    for c in raw.chars() {
        if c.is_whitespace() {
            prev_space = true;
            continue;
        }
        if is_bidi_format_char(c) || c.is_control() {
            continue;
        }
        let need_space = prev_space && !cleaned.is_empty();
        let need = usize::from(need_space) + 1;
        if out_len.saturating_add(need) > max_chars {
            truncated = true;
            break;
        }
        if need_space {
            cleaned.push(' ');
            out_len += 1;
        }
        cleaned.push(c);
        out_len += 1;
        prev_space = false;
    }

    if !truncated {
        return cleaned;
    }

    while out_len >= max_chars && cleaned.pop().is_some() {
        out_len -= 1;
    }
    while cleaned.ends_with(' ') {
        cleaned.pop();
    }
    cleaned.push('…');
    cleaned
}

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
    let safe_label = sanitize_action_text(label, ACTION_NAME_MAX_CHARS);
    match loc {
        UiLocale::ZhCn => {
            format!("已将进程 PID {target_pid} 绑定至 {safe_label}（作用于 {threads_ok} 个线程）。")
        }
        UiLocale::EnUs => format!("Pinned PID {target_pid} to {safe_label} ({threads_ok} threads)."),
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
        "已取消 Polkit 授权，进程优先级未变更。",
        "Polkit authentication cancelled; priority unchanged.",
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
            format!("将进程 {safe_name} (PID {target_pid}) 设为高优先 ({nice_str})？")
        }
        UiLocale::EnUs => {
            format!("Boost {safe_name} (PID {target_pid}) to high priority ({nice_str})?")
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
