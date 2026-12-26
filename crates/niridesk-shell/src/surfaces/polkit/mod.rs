//! Surface 7B: Native `Polkit Authentication Dialog`
//! (`namespace = "niridesk-polkit"`, `KeyboardMode::Exclusive`).
//!
//! Screencast-blocked modal authentication dialog driven by `PolkitAgentRegistration`
//! (`org.freedesktop.PolicyKit1.AuthenticationAgent`) and verified via
//! `authenticate_polkit_cookie`.
//!
//! Submodule layout:
//! - [`sanitize`]: Control/Bidi stripping, whitespace collapsing, and length caps for
//!   untrusted Polkit prompt text (without mutating the raw cookie/username submitted to PAM).
//! - [`build`]: GTK4 layer-shell widget construction and weak-ref signal wiring.
//! - [`state_sync`]: Locale updates, prompt population/presentation, auth completion, and teardown.
//!
//! Cycle-safety invariant: all GTK signal closures capture [`WeakPolkitWidgets`] /
//! `glib::WeakRef` handles so no strong widget reference cycles retain the window or children.

mod build;
mod sanitize;
mod state_sync;

#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::{AccessibleExtManual, ObjectExt, WidgetExt};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::PolkitAuthPrompt;
use tokio::sync::mpsc::UnboundedSender;

use crate::state::{ShellModel, UiEvent};
use crate::surfaces::trigger_reliable_focus_grab;

/// Shared `(zh_CN, en_US)` static copy pairs used by both the UI and unit-test copy audit.
pub(super) const COPY_WINDOW_TITLE: (&str, &str) =
    ("NiriDesk Polkit 身份验证", "NiriDesk Polkit Authentication");
pub(super) const COPY_DIALOG_TITLE: (&str, &str) =
    ("Polkit 系统提权验证", "Polkit Authentication");
pub(super) const COPY_DEFAULT_MESSAGE: (&str, &str) = (
    "此系统操作需要管理员身份授权",
    "Administrator authorization is required for this action",
);
pub(super) const COPY_PROMPT_EMPTY_MESSAGE: (&str, &str) = (
    "此系统操作需要验证管理员密码",
    "Administrator password verification is required",
);
pub(super) const COPY_DEFAULT_ACTION: (&str, &str) =
    ("Polkit 权限请求", "Polkit Authorization Request");
pub(super) const COPY_DEFAULT_USER: (&str, &str) = ("当前管理员", "Administrator");
pub(super) const COPY_USER_TOOLTIP: (&str, &str) =
    ("选择授权身份账户", "Select authorizing user account");
pub(super) const COPY_PASSWORD_TOOLTIP: (&str, &str) =
    ("输入当前管理员密码…", "Enter administrator password…");
pub(super) const COPY_PEEK_SHOW: (&str, &str) = ("显示密码明文", "Show password");
pub(super) const COPY_PEEK_HIDE: (&str, &str) = ("隐藏密码明文", "Hide password");
pub(super) const COPY_CAPSLOCK_ACTIVE: (&str, &str) = ("大写锁定已开启", "Caps Lock is active");
pub(super) const COPY_CANCEL_LABEL: (&str, &str) = ("取消 (Esc)", "Cancel (Esc)");
pub(super) const COPY_CANCEL_TOOLTIP: (&str, &str) =
    ("取消当前授权请求 (Esc)", "Cancel authorization request (Esc)");
pub(super) const COPY_SUBMIT_LABEL: (&str, &str) = ("授权验证 (Enter)", "Authenticate (Enter)");
pub(super) const COPY_SUBMIT_VERIFYING: (&str, &str) = ("验证中…", "Verifying…");
pub(super) const COPY_SUBMIT_TOOLTIP: (&str, &str) = (
    "提交密码进行 Polkit 授权 (Enter)",
    "Submit password for Polkit authorization (Enter)",
);
pub(super) const COPY_EMPTY_PASSWORD_ERR: (&str, &str) = (
    "请输入管理员密码后再提交",
    "Please enter your password before submitting",
);
pub(super) const COPY_AUTH_FAILED_FALLBACK: (&str, &str) = (
    "密码验证未通过，请重新输入",
    "Authentication failed, please try again",
);

#[cfg(test)]
pub(super) const ALL_STATIC_COPY_PAIRS: &[(&str, &str)] = &[
    COPY_WINDOW_TITLE,
    COPY_DIALOG_TITLE,
    COPY_DEFAULT_MESSAGE,
    COPY_PROMPT_EMPTY_MESSAGE,
    COPY_DEFAULT_ACTION,
    COPY_DEFAULT_USER,
    COPY_USER_TOOLTIP,
    COPY_PASSWORD_TOOLTIP,
    COPY_PEEK_SHOW,
    COPY_PEEK_HIDE,
    COPY_CAPSLOCK_ACTIVE,
    COPY_CANCEL_LABEL,
    COPY_CANCEL_TOOLTIP,
    COPY_SUBMIT_LABEL,
    COPY_SUBMIT_VERIFYING,
    COPY_SUBMIT_TOOLTIP,
    COPY_EMPTY_PASSWORD_ERR,
    COPY_AUTH_FAILED_FALLBACK,
];

#[inline]
pub(super) fn tr_pair(loc: UiLocale, pair: (&'static str, &'static str)) -> &'static str {
    tr(loc, pair.0, pair.1)
}

#[inline]
pub(super) fn set_tip_and_a11y(widget: &(impl WidgetExt + AccessibleExtManual), tip: &str) {
    widget.set_tooltip_text(Some(tip));
    widget.update_property(&[gtk4::accessible::Property::Label(tip)]);
}

/// Weak GTK widget bundle captured by signal closures to break reference cycles.
#[derive(Clone)]
pub(super) struct WeakPolkitWidgets {
    pub(super) user_dropdown: glib::WeakRef<gtk4::DropDown>,
    pub(super) password_entry: glib::WeakRef<gtk4::Entry>,
    pub(super) peek_btn: glib::WeakRef<gtk4::Button>,
    pub(super) caps_label: glib::WeakRef<gtk4::Label>,
    pub(super) error_label: glib::WeakRef<gtk4::Label>,
    pub(super) submit_btn: glib::WeakRef<gtk4::Button>,
    pub(super) submit_label: glib::WeakRef<gtk4::Label>,
    pub(super) verify_spinner: glib::WeakRef<gtk4::Spinner>,
}

impl WeakPolkitWidgets {
    // Explicit widget refs (8 args) downgrade directly into WeakPolkitWidgets.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn from_widgets(
        user_dropdown: &gtk4::DropDown,
        password_entry: &gtk4::Entry,
        peek_btn: &gtk4::Button,
        caps_label: &gtk4::Label,
        error_label: &gtk4::Label,
        submit_btn: &gtk4::Button,
        submit_label: &gtk4::Label,
        verify_spinner: &gtk4::Spinner,
    ) -> Self {
        Self {
            user_dropdown: user_dropdown.downgrade(),
            password_entry: password_entry.downgrade(),
            peek_btn: peek_btn.downgrade(),
            caps_label: caps_label.downgrade(),
            error_label: error_label.downgrade(),
            submit_btn: submit_btn.downgrade(),
            submit_label: submit_label.downgrade(),
            verify_spinner: verify_spinner.downgrade(),
        }
    }
}

pub struct PolkitDialogSurface {
    pub window: gtk4::ApplicationWindow,
    title_label: gtk4::Label,
    message_label: gtk4::Label,
    action_label: gtk4::Label,
    user_dropdown: gtk4::DropDown,
    password_entry: gtk4::Entry,
    peek_btn: gtk4::Button,
    caps_label: gtk4::Label,
    error_label: gtk4::Label,
    cancel_btn: gtk4::Button,
    submit_btn: gtk4::Button,
    submit_label: gtk4::Label,
    verify_spinner: gtk4::Spinner,
    active_prompt: Rc<RefCell<Option<PolkitAuthPrompt>>>,
    locale: Rc<Cell<UiLocale>>,
    pending_focus: Rc<Cell<bool>>,
}

impl PolkitDialogSurface {
    pub fn new(
        app: &gtk4::Application,
        model: &ShellModel,
        ui_tx: UnboundedSender<UiEvent>,
    ) -> Self {
        build::build_polkit_dialog_surface(app, model, ui_tx)
    }

    pub fn grab_initial_focus(&self) {
        trigger_reliable_focus_grab(&self.password_entry, &self.pending_focus);
    }

    pub fn is_open(&self) -> bool {
        self.active_prompt.borrow().is_some()
    }

    pub fn active_cookie(&self) -> Option<String> {
        self.active_prompt
            .borrow()
            .as_ref()
            .map(|p| p.cookie.clone())
    }

    pub fn matches_cookie(&self, cookie: &str) -> bool {
        self.active_prompt
            .borrow()
            .as_ref()
            .is_some_and(|p| p.cookie == cookie)
    }
}
