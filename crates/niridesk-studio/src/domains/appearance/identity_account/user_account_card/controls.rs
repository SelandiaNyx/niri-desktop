//! Weak login-shell controls. Selection is always the exact registered
//! path. Missing, unverified or read-only records cannot activate a
//! substitute. This file has no authority to open or modify accounts.

use super::layout::UserAccountWidgets;
use super::sanitize::{
    format_shell_confirm_body, format_shell_option_label, sanitize_shell_path_display,
};
use gtk4::glib::WeakRef;
use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::LoginShellError;
use std::cell::Cell;

pub(super) struct Controls {
    verified_choice: Cell<bool>,
    dropdown: WeakRef<gtk4::DropDown>,
    apply: WeakRef<gtk4::Button>,
    undo: WeakRef<gtk4::Button>,
    reload: WeakRef<gtk4::Button>,
    current: WeakRef<gtk4::Label>,
    status: WeakRef<gtk4::Label>,
}

impl Controls {
    pub(super) fn new(widgets: &UserAccountWidgets) -> Self {
        Self {
            verified_choice: Cell::new(false),
            dropdown: widgets.shell_dropdown.downgrade(),
            apply: widgets.apply_shell_btn.downgrade(),
            undo: widgets.undo_shell_btn.downgrade(),
            reload: widgets.reload_shell_btn.downgrade(),
            current: widgets.shell_val_lbl.downgrade(),
            status: widgets.shell_status.downgrade(),
        }
    }

    pub(super) fn selected(&self) -> Option<usize> {
        if !self.verified_choice.get() {
            return None;
        }
        let index = self.dropdown.upgrade()?.selected();
        (index != gtk4::INVALID_LIST_POSITION).then_some(index as usize)
    }

    pub(super) fn display(&self, current: &str, paths: &[&str]) {
        self.verified_choice.set(false);
        let Some(dropdown) = self.dropdown.upgrade() else {
            return;
        };
        let text = sanitize_shell_path_display(current);
        if let Some(label) = self.current.upgrade() {
            label.set_text(&text);
            label.set_tooltip_text(Some(&text));
        }
        if let Some(index) = paths.iter().position(|path| *path == current) {
            let names: Vec<_> = paths
                .iter()
                .map(|path| format_shell_option_label(path))
                .collect();
            let labels: Vec<_> = names.iter().map(String::as_str).collect();
            dropdown.set_model(Some(&gtk4::StringList::new(&labels)));
            dropdown.set_selected(index as u32);
            self.verified_choice.set(true);
        } else {
            dropdown.set_model(Some(&gtk4::StringList::new(&[text.as_str()])));
            dropdown.set_selected(0);
            dropdown.set_sensitive(false);
        }
    }

    pub(super) fn sync(&self, busy: bool, editable: bool, changed: bool, can_undo: bool) {
        let editable = editable && self.verified_choice.get();
        if let Some(button) = self.reload.upgrade() {
            button.set_sensitive(!busy);
        }
        if let Some(dropdown) = self.dropdown.upgrade() {
            dropdown.set_sensitive(!busy && editable);
        }
        if let Some(button) = self.apply.upgrade() {
            button.set_sensitive(!busy && editable && changed);
        }
        if let Some(button) = self.undo.upgrade() {
            button.set_visible(editable && can_undo);
            button.set_sensitive(!busy && editable && can_undo);
        }
    }

    pub(super) fn message(&self, text: &str, error: bool) {
        let Some(status) = self.status.upgrade() else {
            return;
        };
        if error {
            status.add_css_class("error");
        } else {
            status.remove_css_class("error");
        }
        status.set_text(text);
    }
}

pub(super) fn confirmation(
    loc: UiLocale,
    username: &str,
    uid: u32,
    previous: &str,
    target: &str,
    undo: bool,
) -> libadwaita::AlertDialog {
    let heading = if undo {
        tr(
            loc,
            "恢复上次登录终端？",
            "Restore the previous login shell?",
        )
    } else {
        tr(loc, "更改登录终端？", "Change your login shell?")
    };
    let summary = format_shell_confirm_body(username, target, loc);
    let old = sanitize_shell_path_display(previous);
    let current = tr(loc, "当前登录终端", "Current login shell");
    let id = tr(loc, "用户编号", "User ID");
    let label = gtk4::Label::builder()
        .label(format!("{summary}\n{id} {uid} · {current} {old}"))
        .wrap(true)
        .xalign(0.)
        .max_width_chars(38)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .build();
    label.set_css_classes(&["nd-inset", "nd-user-content"]);
    let dialog = libadwaita::AlertDialog::builder()
        .heading(heading)
        .body(tr(loc,
            "当前会话不受影响。新程序将在下次登录时启动，程序异常可能导致登录失败。",
            "Your current session stays open. The new shell starts on your next login. A broken shell may prevent you from signing in."))
        .extra_child(&label).build();
    dialog.add_response("cancel", tr(loc, "取消", "Cancel"));
    dialog.add_response("confirm", tr(loc, "继续授权", "Authorize"));
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog.set_response_appearance("confirm", libadwaita::ResponseAppearance::Destructive);
    dialog
}

pub(super) fn explanation(loc: UiLocale, error: LoginShellError) -> &'static str {
    use LoginShellError::*;
    match error {
        Unsupported => tr(
            loc,
            "无法核实当前本地账户或登录终端，仅可查看。",
            "The local account or login shell could not be verified. Viewing only.",
        ),
        Unreadable => tr(
            loc,
            "无法读取账户或登录策略，请重新读取。",
            "Could not read the account or login policy. Reload to try again.",
        ),
        InvalidSelection => tr(
            loc,
            "请选择其他已核实的登录终端。",
            "Choose another verified shell.",
        ),
        MissingHelper => tr(
            loc,
            "缺少可信的账户助手或系统工具，仅可查看。",
            "A trusted account helper or system utility is unavailable. Viewing only.",
        ),
        Changed => tr(
            loc,
            "账户或登录终端已变化，请重新读取后确认。",
            "The account or available shells changed. Reload before confirming again.",
        ),
        Cancelled => tr(
            loc,
            "已取消授权，未执行修改。",
            "Authorization cancelled. No change was requested.",
        ),
        Denied => tr(
            loc,
            "授权未通过，未执行修改。",
            "Authorization failed. No change was requested.",
        ),
        Locked => tr(
            loc,
            "账户已锁定或过期，无法更改登录终端。",
            "The account is locked or expired. Its login shell cannot be changed.",
        ),
        PrivateState => tr(
            loc,
            "无法核实账户的登录状态，已停止修改。",
            "Could not verify sign-in eligibility. The change was stopped.",
        ),
        TimedOut => tr(
            loc,
            "等待超时，结果尚未确认。请重新读取后再决定。",
            "The operation timed out. Reload to verify the result before deciding what to do.",
        ),
        Unverified => tr(
            loc,
            "可能已经写入，但未能核实结果。请重新读取，避免重复修改。",
            "The change may have been written. Reload and check the result before trying again.",
        ),
        Failed => tr(
            loc,
            "系统未能完成修改，请重新读取账户。",
            "The system could not complete the change. Reload the account.",
        ),
    }
}
