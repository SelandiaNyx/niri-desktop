//! Surface 7B: Native `Polkit Authentication Dialog` (`namespace = "selandia-polkit"`, `KeyboardMode::Exclusive`).
//!
//! Screencast-blocked modal authentication dialog driven by `PolkitAgentRegistration`
//! (`org.freedesktop.PolicyKit1.AuthenticationAgent`) and verified via `authenticate_polkit_cookie`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use selandia_design::tr;
use selandia_ipc::UiLocale;
use selandia_sys::PolkitAuthPrompt;
use tokio::sync::mpsc::UnboundedSender;

use crate::state::{ShellModel, UiEvent};
use crate::surfaces::{init_layer_window, install_reliable_focus_grab, trigger_reliable_focus_grab};

pub struct PolkitDialogSurface {
    pub window: gtk4::ApplicationWindow,
    title_label: gtk4::Label,
    message_label: gtk4::Label,
    action_label: gtk4::Label,
    user_dropdown: gtk4::DropDown,
    password_entry: gtk4::PasswordEntry,
    error_label: gtk4::Label,
    cancel_btn: gtk4::Button,
    submit_btn: gtk4::Button,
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
            "Selandia Polkit 身份验证",
            "Selandia Polkit Authentication",
        )));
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

        let locale = Rc::new(Cell::new(loc));
        let pending_focus = Rc::new(Cell::new(false));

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
        let title_label = gtk4::Label::new(Some(tr(
            loc,
            "Polkit 系统提权验证",
            "Polkit Authentication",
        )));
        title_label.add_css_class("nyx-section-title");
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
        action_label.add_css_class("nyx-code-preview");
        action_label.set_xalign(0.0);
        action_label.set_ellipsize(pango::EllipsizeMode::Middle);
        card.append(&action_label);

        let user_dropdown =
            gtk4::DropDown::from_strings(&[tr(loc, "当前管理员", "Administrator")]);
        card.append(&user_dropdown);

        let password_entry = gtk4::PasswordEntry::new();
        password_entry.set_show_peek_icon(true);
        password_entry.set_placeholder_text(Some(tr(
            loc,
            "输入当前管理员密码…",
            "Enter administrator password…",
        )));
        card.append(&password_entry);

        let error_label = gtk4::Label::new(None);
        error_label.add_css_class("nyx-caption");
        error_label.set_visible(false);
        error_label.set_xalign(0.0);
        card.append(&error_label);

        let btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let cancel_btn = gtk4::Button::with_label(tr(loc, "取消 (Esc)", "Cancel (Esc)"));
        cancel_btn.add_css_class("nyx-action-btn");
        cancel_btn.set_hexpand(true);

        let submit_btn =
            gtk4::Button::with_label(tr(loc, "授权验证 (Enter)", "Authenticate (Enter)"));
        submit_btn.add_css_class("nyx-action-btn");
        submit_btn.add_css_class("primary");
        submit_btn.set_hexpand(true);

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

        let trigger_cancel = {
            let prompt_ref = Rc::clone(&active_prompt);
            let pw_ref = password_entry.clone();
            let sub_ref = submit_btn.clone();
            let err_ref = error_label.clone();
            let win_ref = window.clone();
            let tx_c = ui_tx;
            move || {
                let cookie = prompt_ref
                    .borrow_mut()
                    .take()
                    .map(|p| p.cookie)
                    .unwrap_or_default();
                pw_ref.set_text("");
                err_ref.set_visible(false);
                sub_ref.set_sensitive(true);
                if gtk4_layer_shell::is_supported() {
                    win_ref.set_keyboard_mode(KeyboardMode::None);
                }
                win_ref.set_visible(false);
                let _ = tx_c.send(UiEvent::CancelPolkitPrompt { cookie });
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
            let key_ctrl = gtk4::EventControllerKey::new();
            key_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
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
            title_label,
            message_label,
            action_label,
            user_dropdown,
            password_entry,
            error_label,
            cancel_btn,
            submit_btn,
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
            "Selandia Polkit 身份验证",
            "Selandia Polkit Authentication",
        )));
        self.title_label
            .set_text(tr(loc, "Polkit 系统提权验证", "Polkit Authentication"));
        self.password_entry.set_placeholder_text(Some(tr(
            loc,
            "输入当前管理员密码…",
            "Enter administrator password…",
        )));
        self.cancel_btn
            .set_label(tr(loc, "取消 (Esc)", "Cancel (Esc)"));
        self.submit_btn
            .set_label(tr(loc, "授权验证 (Enter)", "Authenticate (Enter)"));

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
        self.window.is_visible() && self.active_prompt.borrow().is_some()
    }

    pub fn present_prompt(&self, prompt: PolkitAuthPrompt) {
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

        if gtk4_layer_shell::is_supported() {
            self.window.set_keyboard_mode(KeyboardMode::Exclusive);
        }
        self.window.set_visible(true);
        self.window.present();
        self.grab_initial_focus();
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
        let loc = self.locale.get();
        self.submit_btn.set_sensitive(true);
        if authorized {
            self.close_if_cookie(cookie);
        } else {
            self.error_label.set_text(error.unwrap_or(tr(
                loc,
                "密码验证未通过，请重新输入",
                "Authentication failed, please try again",
            )));
            self.error_label.set_visible(true);
            self.grab_initial_focus();
        }
    }

    pub fn close_if_cookie(&self, cookie: &str) {
        let should_close = self
            .active_prompt
            .borrow()
            .as_ref()
            .is_some_and(|p| p.cookie == cookie);
        if should_close {
            self.close_any();
        }
    }

    pub fn close_any(&self) {
        *self.active_prompt.borrow_mut() = None;
        self.password_entry.set_text("");
        if gtk4_layer_shell::is_supported() {
            self.window.set_keyboard_mode(KeyboardMode::None);
        }
        self.window.set_visible(false);
    }
}
