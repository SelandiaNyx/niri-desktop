//! State synchronization, prompt presentation, auth completion, and teardown helpers for
//! [`PolkitDialogSurface`].
//!
//! Safety boundary:
//! - Untrusted fields from `PolkitAuthPrompt` and auth errors pass through
//!   [`sanitize_polkit_text`] before reaching GTK labels, tooltips, or dropdown display items.
//! - The raw `PolkitAuthPrompt` is retained verbatim in `active_prompt` so submission sends
//!   exact unmodified usernames and cookies.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4_layer_shell::{KeyboardMode, LayerShell};
use niridesk_ipc::UiLocale;
use niridesk_sys::PolkitAuthPrompt;

use super::sanitize::{
    MAX_POLKIT_ACTION_ID_CHARS, MAX_POLKIT_ERROR_CHARS, MAX_POLKIT_MESSAGE_CHARS,
    MAX_POLKIT_USERNAME_CHARS, sanitize_polkit_text,
};
use super::{
    COPY_AUTH_FAILED_FALLBACK, COPY_CANCEL_LABEL, COPY_CANCEL_TOOLTIP, COPY_CAPSLOCK_ACTIVE,
    COPY_DEFAULT_ACTION, COPY_DEFAULT_MESSAGE, COPY_DEFAULT_USER, COPY_DIALOG_TITLE,
    COPY_PASSWORD_TOOLTIP, COPY_PEEK_HIDE, COPY_PEEK_SHOW, COPY_PROMPT_EMPTY_MESSAGE,
    COPY_SUBMIT_LABEL, COPY_SUBMIT_TOOLTIP, COPY_SUBMIT_VERIFYING, COPY_USER_TOOLTIP,
    COPY_WINDOW_TITLE, PolkitDialogSurface, set_tip_and_a11y, tr_pair,
};

impl PolkitDialogSurface {
    pub fn set_locale(&self, loc: UiLocale) {
        self.locale.set(loc);
        self.window.set_title(Some(tr_pair(loc, COPY_WINDOW_TITLE)));
        self.title_label.set_text(tr_pair(loc, COPY_DIALOG_TITLE));
        let pw_tip = tr_pair(loc, COPY_PASSWORD_TOOLTIP);
        self.password_entry.set_placeholder_text(Some(pw_tip));
        set_tip_and_a11y(&self.password_entry, pw_tip);
        sync_peek_button_visual(
            &self.peek_btn,
            gtk4::prelude::EntryExt::is_visible(&self.password_entry),
            loc,
        );
        self.caps_label.set_text(tr_pair(loc, COPY_CAPSLOCK_ACTIVE));
        set_tip_and_a11y(&self.user_dropdown, tr_pair(loc, COPY_USER_TOOLTIP));
        self.cancel_btn.set_label(tr_pair(loc, COPY_CANCEL_LABEL));
        set_tip_and_a11y(&self.cancel_btn, tr_pair(loc, COPY_CANCEL_TOOLTIP));
        if self.submit_btn.is_sensitive() {
            self.submit_label.set_text(tr_pair(loc, COPY_SUBMIT_LABEL));
        } else {
            self.submit_label
                .set_text(tr_pair(loc, COPY_SUBMIT_VERIFYING));
        }
        set_tip_and_a11y(&self.submit_btn, tr_pair(loc, COPY_SUBMIT_TOOLTIP));

        if self.active_prompt.borrow().is_none() {
            self.message_label
                .set_text(tr_pair(loc, COPY_DEFAULT_MESSAGE));
            self.action_label.remove_css_class("nd-user-content");
            self.action_label
                .set_text(tr_pair(loc, COPY_DEFAULT_ACTION));
            self.action_label.set_tooltip_text(None);
            let list = gtk4::StringList::new(&[tr_pair(loc, COPY_DEFAULT_USER)]);
            self.user_dropdown.set_model(Some(&list));
        }
    }

    pub fn clear_prompt_state(&self) -> Option<String> {
        clear_polkit_prompt_widgets(
            &self.active_prompt,
            &self.password_entry,
            &self.peek_btn,
            &self.caps_label,
            &self.error_label,
            &self.verify_spinner,
            &self.submit_label,
            &self.submit_btn,
            self.locale.get(),
        )
    }

    pub fn populate_prompt(&self, prompt: PolkitAuthPrompt) {
        let loc = self.locale.get();
        let sanitized_message = sanitize_polkit_text(&prompt.message, MAX_POLKIT_MESSAGE_CHARS);
        self.message_label.set_text(if sanitized_message.is_empty() {
            tr_pair(loc, COPY_PROMPT_EMPTY_MESSAGE)
        } else {
            &sanitized_message
        });

        let sanitized_action = sanitize_polkit_text(&prompt.action_id, MAX_POLKIT_ACTION_ID_CHARS);
        if sanitized_action.is_empty() {
            self.action_label.remove_css_class("nd-user-content");
            self.action_label
                .set_text(tr_pair(loc, COPY_DEFAULT_ACTION));
            self.action_label.set_tooltip_text(None);
        } else {
            self.action_label.add_css_class("nd-user-content");
            self.action_label.set_text(&sanitized_action);
            self.action_label.set_tooltip_text(Some(&sanitized_action));
        }

        // Preserve index alignment with raw `prompt.candidate_users` so submission stays exact.
        let fallback_user = tr_pair(loc, COPY_DEFAULT_USER);
        let sanitized_users: Vec<String> = if prompt.candidate_users.is_empty() {
            vec![sanitize_polkit_text(
                &prompt.default_user,
                MAX_POLKIT_USERNAME_CHARS,
            )]
        } else {
            prompt
                .candidate_users
                .iter()
                .map(|u| sanitize_polkit_text(u, MAX_POLKIT_USERNAME_CHARS))
                .collect()
        };
        let display_users: Vec<&str> = sanitized_users
            .iter()
            .map(|u| {
                if u.is_empty() {
                    fallback_user
                } else {
                    u.as_str()
                }
            })
            .collect();
        let list = gtk4::StringList::new(&display_users);
        self.user_dropdown.set_model(Some(&list));
        if let Some(def_pos) = prompt
            .candidate_users
            .iter()
            .position(|u| u == &prompt.default_user)
            && let Ok(idx) = u32::try_from(def_pos)
        {
            self.user_dropdown.set_selected(idx);
        }

        self.password_entry.set_text("");
        self.password_entry.set_visibility(false);
        sync_peek_button_visual(&self.peek_btn, false, loc);
        let live_caps = gdk4::Display::default()
            .and_then(|d| d.default_seat())
            .and_then(|s| s.keyboard())
            .is_some_and(|k| k.is_caps_locked());
        sync_capslock_banner(&self.caps_label, live_caps, loc);
        self.error_label.set_visible(false);
        self.verify_spinner.stop();
        self.verify_spinner.set_visible(false);
        self.submit_label.set_text(tr_pair(loc, COPY_SUBMIT_LABEL));
        self.submit_btn.set_sensitive(true);
        *self.active_prompt.borrow_mut() = Some(prompt);
    }

    pub fn present_prompt(&self, prompt: PolkitAuthPrompt) {
        self.populate_prompt(prompt);
        if crate::wayland_bridge::layer_shell_supported() {
            self.window.set_keyboard_mode(KeyboardMode::Exclusive);
        }
        self.window.set_can_target(true);
        self.window.set_visible(true);
        // Layer-shell `KeyboardMode::Exclusive` + `wl_surface.commit` grants focus directly;
        // calling `present()` on a layer-shell surface triggers GTK4's synchronous
        // `xdg_activation_v1` `wl_display_dispatch_queue()` roundtrip (`serial=0`), which can
        // deadlock waiting on `xdg_activation_token_v1.done` (GTK 4.24 + Niri 26.04).
        if !crate::wayland_bridge::layer_shell_supported() {
            self.window.present();
        }
        self.grab_initial_focus();
    }

    /// Update UI for a completed Polkit attempt; returns `true` if authorized and the dialog should close.
    pub fn handle_auth_finished(&self, cookie: &str, authorized: bool, error: Option<&str>) -> bool {
        if !self.matches_cookie(cookie) {
            return false;
        }
        let loc = self.locale.get();
        self.verify_spinner.stop();
        self.verify_spinner.set_visible(false);
        self.submit_label.set_text(tr_pair(loc, COPY_SUBMIT_LABEL));
        self.submit_btn.set_sensitive(true);
        if authorized {
            true
        } else {
            let sanitized_err = error
                .map(|raw| sanitize_polkit_text(raw, MAX_POLKIT_ERROR_CHARS))
                .filter(|s| !s.is_empty());
            self.error_label.set_text(
                sanitized_err
                    .as_deref()
                    .unwrap_or(tr_pair(loc, COPY_AUTH_FAILED_FALLBACK)),
            );
            self.error_label.set_visible(true);
            self.grab_initial_focus();
            false
        }
    }

    pub fn close_if_cookie(&self, cookie: &str) {
        if self.matches_cookie(cookie) {
            self.close_any();
        }
    }

    pub fn close_any(&self) {
        let _ = self.clear_prompt_state();
        if crate::wayland_bridge::layer_shell_supported() {
            self.window.set_keyboard_mode(KeyboardMode::None);
        }
        let active_ref = Rc::clone(&self.active_prompt);
        crate::surfaces::unmap_window_when_frame_idle(
            self.window.clone(),
            move || active_ref.borrow().is_none(),
            || {},
        );
    }
}

// Flat Polkit widget refs (9 args) mirror the fields reset together on prompt dismissal.
#[allow(clippy::too_many_arguments)]
pub(super) fn clear_polkit_prompt_widgets(
    active_prompt: &Rc<RefCell<Option<PolkitAuthPrompt>>>,
    password_entry: &gtk4::Entry,
    peek_btn: &gtk4::Button,
    caps_label: &gtk4::Label,
    error_label: &gtk4::Label,
    verify_spinner: &gtk4::Spinner,
    submit_label: &gtk4::Label,
    submit_btn: &gtk4::Button,
    loc: UiLocale,
) -> Option<String> {
    let cookie = active_prompt.borrow_mut().take().map(|p| p.cookie);
    password_entry.set_text("");
    password_entry.set_visibility(false);
    sync_peek_button_visual(peek_btn, false, loc);
    caps_label.set_visible(false);
    error_label.set_visible(false);
    verify_spinner.stop();
    verify_spinner.set_visible(false);
    submit_label.set_text(tr_pair(loc, COPY_SUBMIT_LABEL));
    submit_btn.set_sensitive(true);
    cookie
}

pub(super) fn sync_peek_button_visual(btn: &gtk4::Button, visible: bool, loc: UiLocale) {
    let icon = if visible {
        "view-conceal-symbolic"
    } else {
        "view-reveal-symbolic"
    };
    let tip = if visible {
        tr_pair(loc, COPY_PEEK_HIDE)
    } else {
        tr_pair(loc, COPY_PEEK_SHOW)
    };
    btn.set_icon_name(icon);
    set_tip_and_a11y(btn, tip);
}

pub(super) fn sync_capslock_banner(label: &gtk4::Label, active: bool, loc: UiLocale) {
    label.set_text(tr_pair(loc, COPY_CAPSLOCK_ACTIVE));
    label.set_visible(active);
}
