//! Surface 7B: Native `Polkit Authentication Dialog` (`namespace = "selandia-polkit"`, `KeyboardMode::Exclusive`).
//!
//! Screencast-blocked modal authentication dialog driven by `PolkitAgentRegistration`
//! (`org.freedesktop.PolicyKit1.AuthenticationAgent`) and verified via `authenticate_polkit_cookie`.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use selandia_sys::PolkitAuthPrompt;
use tokio::sync::mpsc::UnboundedSender;

use crate::state::UiEvent;
use crate::surfaces::init_layer_window;

pub struct PolkitDialogSurface {
    pub window: gtk4::ApplicationWindow,
    message_label: gtk4::Label,
    action_label: gtk4::Label,
    user_dropdown: gtk4::DropDown,
    password_entry: gtk4::PasswordEntry,
    error_label: gtk4::Label,
    submit_btn: gtk4::Button,
    active_prompt: Rc<RefCell<Option<PolkitAuthPrompt>>>,
}

impl PolkitDialogSurface {
    pub fn new(app: &gtk4::Application, ui_tx: UnboundedSender<UiEvent>) -> Self {
        let window = gtk4::ApplicationWindow::new(app);
        window.set_title(Some("Selandia Polkit Authentication"));
        init_layer_window(
            &window,
            "selandia-polkit",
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

        let scrim = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        scrim.add_css_class("nyx-power-scrim");
        scrim.set_hexpand(true);
        scrim.set_vexpand(true);

        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
        card.add_css_class("nyx-lock-card");
        card.set_size_request(432, -1);
        card.set_halign(gtk4::Align::Center);
        card.set_valign(gtk4::Align::Center);

        let hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let shield = gtk4::Image::from_icon_name("dialog-password-symbolic");
        shield.set_pixel_size(24);
        let title = gtk4::Label::new(Some("系统提权身份验证 · PolicyKit"));
        title.add_css_class("nyx-section-title");
        hdr.append(&shield);
        hdr.append(&title);
        card.append(&hdr);

        let message_label = gtk4::Label::new(Some("此操作需要管理员身份授权"));
        message_label.set_wrap(true);
        message_label.set_xalign(0.0);
        card.append(&message_label);

        let action_label = gtk4::Label::new(Some("org.freedesktop.policykit.exec"));
        action_label.add_css_class("nyx-code-preview");
        action_label.set_xalign(0.0);
        action_label.set_ellipsize(pango::EllipsizeMode::Middle);
        card.append(&action_label);

        let user_dropdown = gtk4::DropDown::from_strings(&["SelandiaNyx"]);
        card.append(&user_dropdown);

        let password_entry = gtk4::PasswordEntry::new();
        password_entry.set_show_peek_icon(true);
        password_entry.set_placeholder_text(Some("输入当前管理员密码…"));
        card.append(&password_entry);

        let error_label = gtk4::Label::new(None);
        error_label.add_css_class("nyx-caption");
        error_label.set_visible(false);
        error_label.set_xalign(0.0);
        card.append(&error_label);

        let btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let cancel_btn = gtk4::Button::with_label("取消 (Esc)");
        cancel_btn.add_css_class("nyx-action-btn");
        cancel_btn.set_hexpand(true);

        let submit_btn = gtk4::Button::with_label("授权验证 (Enter)");
        submit_btn.add_css_class("nyx-action-btn");
        submit_btn.add_css_class("primary");
        submit_btn.set_hexpand(true);

        btn_row.append(&cancel_btn);
        btn_row.append(&submit_btn);
        card.append(&btn_row);

        scrim.append(&card);
        window.set_child(Some(&scrim));

        let active_prompt: Rc<RefCell<Option<PolkitAuthPrompt>>> = Rc::new(RefCell::new(None));

        // Submit handler
        let trigger_submit = {
            let prompt_ref = Rc::clone(&active_prompt);
            let dd_ref = user_dropdown.clone();
            let pw_ref = password_entry.clone();
            let sub_ref = submit_btn.clone();
            let err_ref = error_label.clone();
            let tx_c = ui_tx.clone();
            move || {
                let Some(prompt) = prompt_ref.borrow().clone() else {
                    return;
                };
                let sel_idx = dd_ref.selected() as usize;
                let username = prompt
                    .candidate_users
                    .get(sel_idx)
                    .cloned()
                    .unwrap_or_else(|| prompt.default_user.clone());
                let pw_bytes = pw_ref.text().as_bytes().to_vec();
                pw_ref.set_text("");
                sub_ref.set_sensitive(false);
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
            let ts = trigger_submit;
            password_entry.connect_activate(move |_| ts());
        }

        // Cancel handler (`Cancel` button + `Esc`)
        let trigger_cancel = {
            let prompt_ref = Rc::clone(&active_prompt);
            let pw_ref = password_entry.clone();
            let tx_c = ui_tx;
            move || {
                pw_ref.set_text("");
                if let Some(prompt) = prompt_ref.borrow_mut().take() {
                    let _ = tx_c.send(UiEvent::CancelPolkitPrompt {
                        cookie: prompt.cookie,
                    });
                }
            }
        };
        {
            let tc = trigger_cancel.clone();
            cancel_btn.connect_clicked(move |_| tc());
        }
        {
            let tc = trigger_cancel;
            let key_ctrl = gtk4::EventControllerKey::new();
            key_ctrl.connect_key_pressed(move |_, keyval, _, _| {
                if keyval == gdk4::Key::Escape {
                    tc();
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
            window.add_controller(key_ctrl);
        }

        Self {
            window,
            message_label,
            action_label,
            user_dropdown,
            password_entry,
            error_label,
            submit_btn,
            active_prompt,
        }
    }

    pub fn is_open(&self) -> bool {
        self.window.is_visible()
    }

    pub fn present_prompt(&self, prompt: PolkitAuthPrompt) {
        self.message_label.set_text(if prompt.message.is_empty() {
            "此系统操作需要验证管理员密码"
        } else {
            &prompt.message
        });
        self.action_label.set_text(&prompt.action_id);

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
        self.error_label.set_visible(false);
        self.submit_btn.set_sensitive(true);
        *self.active_prompt.borrow_mut() = Some(prompt);
        self.window.set_visible(true);
        let _ = self.password_entry.grab_focus();
    }

    pub fn handle_auth_finished(&self, cookie: &str, authorized: bool, error: Option<&str>) {
        let matches = self
            .active_prompt
            .borrow()
            .as_ref()
            .is_some_and(|p| p.cookie == cookie);
        if !matches {
            return;
        }
        self.submit_btn.set_sensitive(true);
        if authorized {
            self.close_if_cookie(cookie);
        } else {
            self.error_label
                .set_text(error.unwrap_or("验证未通过，请重新输入密码"));
            self.error_label.set_visible(true);
            let _ = self.password_entry.grab_focus();
        }
    }

    pub fn close_if_cookie(&self, cookie: &str) {
        let should_close = self
            .active_prompt
            .borrow()
            .as_ref()
            .is_some_and(|p| p.cookie == cookie);
        if should_close {
            *self.active_prompt.borrow_mut() = None;
            self.password_entry.set_text("");
            self.window.set_visible(false);
        }
    }

    pub fn close_any(&self) {
        *self.active_prompt.borrow_mut() = None;
        self.password_entry.set_text("");
        self.window.set_visible(false);
    }
}
