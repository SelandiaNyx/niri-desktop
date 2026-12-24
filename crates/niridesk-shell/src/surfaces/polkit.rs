//! Surface 7B: Native `Polkit Authentication Dialog` (`namespace = "niridesk-polkit"`, `KeyboardMode::Exclusive`).
//!
//! Screencast-blocked modal authentication dialog driven by `PolkitAgentRegistration`
//! (`org.freedesktop.PolicyKit1.AuthenticationAgent`) and verified via `authenticate_polkit_cookie`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::PolkitAuthPrompt;
use tokio::sync::mpsc::UnboundedSender;

use crate::state::{SecretBytes, ShellModel, UiEvent};
use crate::surfaces::{init_layer_window, install_reliable_focus_grab, trigger_reliable_focus_grab};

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
        let loc = model.locale();
        let window = gtk4::ApplicationWindow::new(app);
        window.set_title(Some(tr(
            loc,
            "NiriDesk Polkit 身份验证",
            "NiriDesk Polkit Authentication",
        )));
        init_layer_window(
            &window,
            "niridesk-polkit",
            Layer::Overlay,
            KeyboardMode::Exclusive,
        );

        if gtk4_layer_shell::is_supported() {
            window.set_exclusive_zone(-1);
            for edge in [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom] {
                window.set_anchor(edge, true);
                window.set_margin(edge, 0);
            }
        }

        let locale = Rc::new(Cell::new(loc));
        let pending_focus = Rc::new(Cell::new(false));

        let scrim = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        scrim.add_css_class("nd-power-scrim");
        scrim.set_hexpand(true);
        scrim.set_vexpand(true);

        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
        card.add_css_class("nd-lock-card");
        card.set_size_request(432, -1);
        card.set_halign(gtk4::Align::Center);
        card.set_valign(gtk4::Align::Center);

        let hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let shield = gtk4::Image::from_icon_name("dialog-password-symbolic");
        shield.set_pixel_size(24);
        let title_label = gtk4::Label::new(Some(tr(
            loc,
            "Polkit 系统提权验证",
            "Polkit Authentication",
        )));
        title_label.add_css_class("nd-section-title");
        hdr.append(&shield);
        hdr.append(&title_label);
        card.append(&hdr);

        let message_label = gtk4::Label::new(Some(tr(
            loc,
            "此系统操作需要管理员身份授权",
            "Administrator authorization is required for this action",
        )));
        message_label.set_wrap(true);
        message_label.set_xalign(0.0);
        card.append(&message_label);

        let action_label = gtk4::Label::new(Some(tr(
            loc,
            "Polkit 权限请求",
            "Polkit Authorization Request",
        )));
        action_label.add_css_class("nd-code-preview");
        action_label.set_xalign(0.0);
        action_label.set_ellipsize(pango::EllipsizeMode::Middle);
        card.append(&action_label);

        let user_dropdown =
            gtk4::DropDown::from_strings(&[tr(loc, "当前管理员", "Administrator")]);
        let user_tip = tr(loc, "选择授权身份账户", "Select authorizing user account");
        user_dropdown.set_tooltip_text(Some(user_tip));
        user_dropdown.update_property(&[gtk4::accessible::Property::Label(user_tip)]);
        card.append(&user_dropdown);

        let pw_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let password_entry = gtk4::Entry::new();
        password_entry.add_css_class("nd-omniray-entry");
        password_entry.set_visibility(false);
        password_entry.set_input_purpose(gtk4::InputPurpose::Password);
        password_entry.set_hexpand(true);
        let pw_tip = tr(loc, "输入当前管理员密码…", "Enter administrator password…");
        password_entry.set_placeholder_text(Some(pw_tip));
        password_entry.set_tooltip_text(Some(pw_tip));
        password_entry.update_property(&[gtk4::accessible::Property::Label(pw_tip)]);

        let peek_btn = gtk4::Button::from_icon_name("view-reveal-symbolic");
        peek_btn.add_css_class("nd-icon-btn");
        peek_btn.set_cursor_from_name(Some("pointer"));
        let peek_tip = tr(loc, "显示密码明文", "Show password");
        peek_btn.set_tooltip_text(Some(peek_tip));
        peek_btn.update_property(&[gtk4::accessible::Property::Label(peek_tip)]);
        {
            let pw_ref = password_entry.clone();
            let loc_ref = Rc::clone(&locale);
            peek_btn.connect_clicked(move |btn| {
                let next_vis = !gtk4::prelude::EntryExt::is_visible(&pw_ref);
                pw_ref.set_visibility(next_vis);
                sync_peek_button_visual(btn, next_vis, loc_ref.get());
            });
        }
        pw_row.append(&password_entry);
        pw_row.append(&peek_btn);
        card.append(&pw_row);

        let caps_label = gtk4::Label::new(Some(tr(
            loc,
            "大写锁定已开启",
            "Caps Lock is active",
        )));
        caps_label.add_css_class("nd-caps-banner");
        caps_label.add_css_class("nd-badge");
        caps_label.add_css_class("nd-badge-warn");
        caps_label.set_halign(gtk4::Align::Start);
        caps_label.set_visible(false);
        card.append(&caps_label);

        let error_label = gtk4::Label::new(None);
        error_label.add_css_class("nd-caption");
        error_label.add_css_class("error");
        error_label.set_visible(false);
        error_label.set_xalign(0.0);
        card.append(&error_label);

        let btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let cancel_btn = gtk4::Button::with_label(tr(loc, "取消 (Esc)", "Cancel (Esc)"));
        cancel_btn.add_css_class("nd-action-btn");
        cancel_btn.set_hexpand(true);
        cancel_btn.set_cursor_from_name(Some("pointer"));
        let cancel_tip = tr(loc, "取消当前授权请求 (Esc)", "Cancel authorization request (Esc)");
        cancel_btn.set_tooltip_text(Some(cancel_tip));
        cancel_btn.update_property(&[gtk4::accessible::Property::Label(cancel_tip)]);

        let submit_btn = gtk4::Button::new();
        submit_btn.add_css_class("nd-action-btn");
        submit_btn.add_css_class("primary");
        submit_btn.set_hexpand(true);
        submit_btn.set_cursor_from_name(Some("pointer"));
        let submit_inner = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        submit_inner.set_halign(gtk4::Align::Center);
        let verify_spinner = gtk4::Spinner::new();
        verify_spinner.set_visible(false);
        let submit_label =
            gtk4::Label::new(Some(tr(loc, "授权验证 (Enter)", "Authenticate (Enter)")));
        submit_inner.append(&verify_spinner);
        submit_inner.append(&submit_label);
        submit_btn.set_child(Some(&submit_inner));
        let submit_tip = tr(loc, "提交密码进行 Polkit 授权 (Enter)", "Submit password for Polkit authorization (Enter)");
        submit_btn.set_tooltip_text(Some(submit_tip));
        submit_btn.update_property(&[gtk4::accessible::Property::Label(submit_tip)]);

        btn_row.append(&cancel_btn);
        btn_row.append(&submit_btn);
        card.append(&btn_row);

        scrim.append(&card);
        window.set_child(Some(&scrim));

        install_reliable_focus_grab(&window, &password_entry, &pending_focus);

        let active_prompt: Rc<RefCell<Option<PolkitAuthPrompt>>> = Rc::new(RefCell::new(None));

        let trigger_submit = {
            let prompt_ref = Rc::clone(&active_prompt);
            let dd_ref = user_dropdown.clone();
            let pw_ref = password_entry.clone();
            let sub_ref = submit_btn.clone();
            let sub_lbl_ref = submit_label.clone();
            let spin_ref = verify_spinner.clone();
            let err_ref = error_label.clone();
            let loc_c = Rc::clone(&locale);
            let tx_c = ui_tx.clone();
            move || {
                if !sub_ref.is_sensitive() {
                    return;
                }
                let Some(prompt) = prompt_ref.borrow().clone() else {
                    return;
                };
                let pw_text = pw_ref.text();
                if pw_text.is_empty() {
                    err_ref.set_text(tr(
                        loc_c.get(),
                        "请输入管理员密码后再提交",
                        "Please enter your password before submitting",
                    ));
                    err_ref.set_visible(true);
                    let _ = pw_ref.grab_focus();
                    return;
                }
                let sel_idx = dd_ref.selected() as usize;
                let username = prompt
                    .candidate_users
                    .get(sel_idx)
                    .cloned()
                    .unwrap_or_else(|| prompt.default_user.clone());
                let pw_bytes = SecretBytes::new(pw_text.as_bytes().to_vec());
                drop(pw_text);
                pw_ref.set_text("");
                sub_ref.set_sensitive(false);
                sub_lbl_ref.set_text(tr(loc_c.get(), "验证中…", "Verifying…"));
                spin_ref.set_visible(true);
                spin_ref.start();
                err_ref.set_visible(false);

                let _ = tx_c.send(UiEvent::SubmitPolkitAuth {
                    username,
                    cookie: prompt.cookie,
                    password: pw_bytes,
                });
            }
        };

        {
            let ts = trigger_submit.clone();
            submit_btn.connect_clicked(move |_| ts());
        }
        {
            let err_ref = error_label.clone();
            password_entry.connect_changed(move |_| {
                if err_ref.is_visible() {
                    err_ref.set_visible(false);
                }
            });
        }
        {
            let ts = trigger_submit;
            password_entry.connect_activate(move |_| ts());
        }

        let trigger_cancel = {
            let prompt_ref = Rc::clone(&active_prompt);
            let pw_ref = password_entry.clone();
            let peek_ref = peek_btn.clone();
            let caps_ref = caps_label.clone();
            let sub_ref = submit_btn.clone();
            let sub_lbl_ref = submit_label.clone();
            let spin_ref = verify_spinner.clone();
            let err_ref = error_label.clone();
            let loc_c = Rc::clone(&locale);
            let tx_c = ui_tx;
            move || {
                if let Some(cookie) = clear_polkit_prompt_widgets(
                    &prompt_ref,
                    &pw_ref,
                    &peek_ref,
                    &caps_ref,
                    &err_ref,
                    &spin_ref,
                    &sub_lbl_ref,
                    &sub_ref,
                    loc_c.get(),
                ) {
                    let _ = tx_c.send(UiEvent::CancelPolkitPrompt { cookie });
                }
            }
        };
        {
            let tc = trigger_cancel.clone();
            cancel_btn.connect_clicked(move |_| tc());
        }
        {
            let tc = trigger_cancel.clone();
            window.connect_close_request(move |_| {
                tc();
                glib::Propagation::Stop
            });
        }
        {
            let tc = trigger_cancel;
            let caps_ref = caps_label.clone();
            let loc_ref = Rc::clone(&locale);
            let key_ctrl = gtk4::EventControllerKey::new();
            key_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
            key_ctrl.connect_key_pressed(move |_, keyval, _, state| {
                let caps_active = if keyval == gdk4::Key::Caps_Lock {
                    !state.contains(gdk4::ModifierType::LOCK_MASK)
                } else {
                    state.contains(gdk4::ModifierType::LOCK_MASK)
                };
                sync_capslock_banner(&caps_ref, caps_active, loc_ref.get());
                if keyval == gdk4::Key::Escape {
                    tc();
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
            let caps_rel = caps_label.clone();
            let loc_rel = Rc::clone(&locale);
            key_ctrl.connect_key_released(move |_, _, _, state| {
                sync_capslock_banner(
                    &caps_rel,
                    state.contains(gdk4::ModifierType::LOCK_MASK),
                    loc_rel.get(),
                );
            });
            window.add_controller(key_ctrl);
        }

        Self {
            window,
            title_label,
            message_label,
            action_label,
            user_dropdown,
            password_entry,
            peek_btn,
            caps_label,
            error_label,
            cancel_btn,
            submit_btn,
            submit_label,
            verify_spinner,
            active_prompt,
            locale,
            pending_focus,
        }
    }

    pub fn grab_initial_focus(&self) {
        trigger_reliable_focus_grab(&self.password_entry, &self.pending_focus);
    }

    pub fn set_locale(&self, loc: UiLocale) {
        self.locale.set(loc);
        self.window.set_title(Some(tr(
            loc,
            "NiriDesk Polkit 身份验证",
            "NiriDesk Polkit Authentication",
        )));
        self.title_label
            .set_text(tr(loc, "Polkit 系统提权验证", "Polkit Authentication"));
        let pw_tip = tr(loc, "输入当前管理员密码…", "Enter administrator password…");
        self.password_entry.set_placeholder_text(Some(pw_tip));
        self.password_entry.set_tooltip_text(Some(pw_tip));
        self.password_entry
            .update_property(&[gtk4::accessible::Property::Label(pw_tip)]);
        sync_peek_button_visual(
            &self.peek_btn,
            gtk4::prelude::EntryExt::is_visible(&self.password_entry),
            loc,
        );
        self.caps_label.set_text(tr(
            loc,
            "大写锁定已开启",
            "Caps Lock is active",
        ));
        let user_tip = tr(loc, "选择授权身份账户", "Select authorizing user account");
        self.user_dropdown.set_tooltip_text(Some(user_tip));
        self.user_dropdown
            .update_property(&[gtk4::accessible::Property::Label(user_tip)]);
        self.cancel_btn
            .set_label(tr(loc, "取消 (Esc)", "Cancel (Esc)"));
        let cancel_tip = tr(loc, "取消当前授权请求 (Esc)", "Cancel authorization request (Esc)");
        self.cancel_btn.set_tooltip_text(Some(cancel_tip));
        self.cancel_btn
            .update_property(&[gtk4::accessible::Property::Label(cancel_tip)]);
        if self.submit_btn.is_sensitive() {
            self.submit_label
                .set_text(tr(loc, "授权验证 (Enter)", "Authenticate (Enter)"));
        } else {
            self.submit_label
                .set_text(tr(loc, "验证中…", "Verifying…"));
        }
        let submit_tip = tr(
            loc,
            "提交密码进行 Polkit 授权 (Enter)",
            "Submit password for Polkit authorization (Enter)",
        );
        self.submit_btn.set_tooltip_text(Some(submit_tip));
        self.submit_btn
            .update_property(&[gtk4::accessible::Property::Label(submit_tip)]);

        if self.active_prompt.borrow().is_none() {
            self.message_label.set_text(tr(
                loc,
                "此系统操作需要管理员身份授权",
                "Administrator authorization is required for this action",
            ));
            self.action_label.set_text(tr(
                loc,
                "Polkit 权限请求",
                "Polkit Authorization Request",
            ));
            let list = gtk4::StringList::new(&[tr(loc, "当前管理员", "Administrator")]);
            self.user_dropdown.set_model(Some(&list));
        }
    }

    pub fn is_open(&self) -> bool {
        self.active_prompt.borrow().is_some()
    }

    pub fn active_cookie(&self) -> Option<String> {
        self.active_prompt.borrow().as_ref().map(|p| p.cookie.clone())
    }

    pub fn matches_cookie(&self, cookie: &str) -> bool {
        self.active_prompt
            .borrow()
            .as_ref()
            .is_some_and(|p| p.cookie == cookie)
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
        self.message_label.set_text(if prompt.message.is_empty() {
            tr(
                loc,
                "此系统操作需要验证管理员密码",
                "Administrator password verification is required",
            )
        } else {
            &prompt.message
        });
        self.action_label.set_text(&prompt.action_id);
        self.action_label.set_tooltip_text(Some(&prompt.action_id));

        let users: Vec<&str> = if prompt.candidate_users.is_empty() {
            vec![prompt.default_user.as_str()]
        } else {
            prompt.candidate_users.iter().map(String::as_str).collect()
        };
        let list = gtk4::StringList::new(&users);
        self.user_dropdown.set_model(Some(&list));
        if let Some(def_pos) = prompt
            .candidate_users
            .iter()
            .position(|u| u == &prompt.default_user)
        {
            self.user_dropdown.set_selected(def_pos as u32);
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
        self.submit_label
            .set_text(tr(loc, "授权验证 (Enter)", "Authenticate (Enter)"));
        self.submit_btn.set_sensitive(true);
        *self.active_prompt.borrow_mut() = Some(prompt);
    }

    pub fn present_prompt(&self, prompt: PolkitAuthPrompt) {
        self.populate_prompt(prompt);
        if gtk4_layer_shell::is_supported() {
            self.window.set_keyboard_mode(KeyboardMode::Exclusive);
        }
        self.window.set_can_target(true);
        self.window.set_visible(true);
        self.window.present();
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
        self.submit_label
            .set_text(tr(loc, "授权验证 (Enter)", "Authenticate (Enter)"));
        self.submit_btn.set_sensitive(true);
        if authorized {
            true
        } else {
            self.error_label.set_text(error.unwrap_or(tr(
                loc,
                "密码验证未通过，请重新输入",
                "Authentication failed, please try again",
            )));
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
        if gtk4_layer_shell::is_supported() {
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

#[allow(clippy::too_many_arguments)]
fn clear_polkit_prompt_widgets(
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
    submit_label.set_text(tr(loc, "授权验证 (Enter)", "Authenticate (Enter)"));
    submit_btn.set_sensitive(true);
    cookie
}

fn sync_peek_button_visual(btn: &gtk4::Button, visible: bool, loc: UiLocale) {
    let icon = if visible {
        "view-conceal-symbolic"
    } else {
        "view-reveal-symbolic"
    };
    let tip = if visible {
        tr(loc, "隐藏密码明文", "Hide password")
    } else {
        tr(loc, "显示密码明文", "Show password")
    };
    btn.set_icon_name(icon);
    btn.set_tooltip_text(Some(tip));
    btn.update_property(&[gtk4::accessible::Property::Label(tip)]);
}

fn sync_capslock_banner(label: &gtk4::Label, active: bool, loc: UiLocale) {
    label.set_text(tr(loc, "大写锁定已开启", "Caps Lock is active"));
    label.set_visible(active);
}
