//! Surface 7C: Native screencast-blocked Passkey / FIDO2 / SSH-SK User Verification Prompt
//! (`namespace = "niridesk-passkey"`, `Layer::Overlay`, `KeyboardMode::Exclusive`).
//!
//! - **What this file owns**:
//!   - [`PasskeyPromptKind`] & [`PasskeyPromptRequest`] payloads.
//!   - [`PasskeyPromptSurface`]: Spatial Glass v2 modal verification dialog displaying RP ID /
//!     SSH target, account / fingerprint (`.nd-user-content`), algorithm badge, optional `fprintd`
//!     biometric hint, and redacted secret entry (`SecretBytes`, zeroized on drop).
//! - **Explicitly does NOT own**: Vault decryption or cryptographic signing (`niridesk-sys::passkey`)
//!   or frame-clock retirement orchestration (`daemon/passkey_events.rs`).
//! - **Security invariants**: Screencast-blocked via `niri/conf/layer-rules.kdl` (`block-out-from "screencast"`),
//!   clears password entry text immediately on submit/cancel/retire, and enforces strict single-language copy.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use tokio::sync::mpsc::UnboundedSender;

use crate::state::{SecretBytes, ShellModel, UiEvent};
use crate::surfaces::{init_layer_window, install_reliable_focus_grab, trigger_reliable_focus_grab};

/// Operation type shown inside [`PasskeyPromptSurface`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasskeyPromptKind {
    MakeCredential,
    GetAssertion,
    SshSign,
}

/// Request metadata required to present a native passkey/SSH user-verification overlay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasskeyPromptRequest {
    pub request_id: String,
    pub kind: PasskeyPromptKind,
    pub rp_id_or_label: String,
    pub account_or_fingerprint: String,
    pub algorithm_label: String,
    pub fprintd_enrolled: bool,
    pub backend_label: String,
}

/// Screencast-blocked native modal confirmation overlay for WebAuthn, CTAP2, and SSH-SK operations.
pub struct PasskeyPromptSurface {
    pub window: gtk4::ApplicationWindow,
    title_label: gtk4::Label,
    subtitle_label: gtk4::Label,
    target_key_label: gtk4::Label,
    target_val_label: gtk4::Label,
    account_key_label: gtk4::Label,
    account_val_label: gtk4::Label,
    meta_label: gtk4::Label,
    bio_hint_label: gtk4::Label,
    secret_entry: gtk4::Entry,
    peek_btn: gtk4::Button,
    caps_label: gtk4::Label,
    error_label: gtk4::Label,
    cancel_btn: gtk4::Button,
    approve_btn: gtk4::Button,
    active_request: Rc<RefCell<Option<PasskeyPromptRequest>>>,
    locale: Rc<Cell<UiLocale>>,
    pending_focus: Rc<Cell<bool>>,
}

impl PasskeyPromptSurface {
    pub fn new(
        app: &gtk4::Application,
        model: &ShellModel,
        ui_tx: UnboundedSender<UiEvent>,
    ) -> Self {
        let loc = model.locale();
        let window = gtk4::ApplicationWindow::new(app);
        window.set_title(Some(tr(
            loc,
            "NiriDesk 通行密钥验证",
            "NiriDesk Passkey Verification",
        )));
        init_layer_window(
            &window,
            "niridesk-passkey",
            Layer::Overlay,
            KeyboardMode::Exclusive,
        );

        if crate::wayland_bridge::layer_shell_supported() {
            window.set_exclusive_zone(-1);
            for edge in [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom] {
                window.set_anchor(edge, true);
                window.set_margin(edge, 0);
            }
        }

        let locale = Rc::new(Cell::new(loc));
        let pending_focus = Rc::new(Cell::new(false));
        let active_request: Rc<RefCell<Option<PasskeyPromptRequest>>> = Rc::new(RefCell::new(None));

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
        let icon = gtk4::Image::from_icon_name("security-high-symbolic");
        icon.set_pixel_size(24);
        let title_label = gtk4::Label::new(Some(tr(
            loc,
            "通行密钥安全确认",
            "Passkey Verification",
        )));
        title_label.add_css_class("nd-section-title");
        hdr.append(&icon);
        hdr.append(&title_label);
        card.append(&hdr);

        let subtitle_label = gtk4::Label::new(Some(tr(
            loc,
            "请确认此身份签名请求并完成验证",
            "Confirm this signing request and verify your identity",
        )));
        subtitle_label.set_wrap(true);
        subtitle_label.set_xalign(0.0);
        card.append(&subtitle_label);

        let details = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        details.add_css_class("nd-inset");
        let target_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let target_key_label = gtk4::Label::new(Some(tr(loc, "请求来源", "Origin")));
        target_key_label.add_css_class("nd-dim-label");
        let target_val_label = gtk4::Label::new(Some("—"));
        target_val_label.add_css_class("nd-user-content");
        target_val_label.set_xalign(0.0);
        target_val_label.set_hexpand(true);
        target_val_label.set_ellipsize(gtk4::pango::EllipsizeMode::Middle);
        target_row.append(&target_key_label);
        target_row.append(&target_val_label);

        let account_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let account_key_label = gtk4::Label::new(Some(tr(loc, "账户标识", "Account")));
        account_key_label.add_css_class("nd-dim-label");
        let account_val_label = gtk4::Label::new(Some("—"));
        account_val_label.add_css_class("nd-user-content");
        account_val_label.set_xalign(0.0);
        account_val_label.set_hexpand(true);
        account_val_label.set_ellipsize(gtk4::pango::EllipsizeMode::Middle);
        account_row.append(&account_key_label);
        account_row.append(&account_val_label);

        let meta_label = gtk4::Label::new(Some(""));
        meta_label.add_css_class("nd-user-content");
        meta_label.add_css_class("nd-dim-label");
        meta_label.set_xalign(0.0);

        details.append(&target_row);
        details.append(&account_row);
        details.append(&meta_label);
        card.append(&details);

        let bio_hint_label = gtk4::Label::new(Some(tr(
            loc,
            "已检测到指纹识别，可轻触传感器或输入密码验证",
            "Fingerprint sensor ready — touch sensor or enter passphrase",
        )));
        bio_hint_label.add_css_class("nd-dim-label");
        bio_hint_label.set_wrap(true);
        bio_hint_label.set_xalign(0.0);
        bio_hint_label.set_visible(false);
        card.append(&bio_hint_label);

        let entry_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let secret_entry = gtk4::Entry::new();
        secret_entry.set_visibility(false);
        secret_entry.set_hexpand(true);
        secret_entry.set_placeholder_text(Some(tr(
            loc,
            "输入金库口令或会话密码",
            "Enter vault passphrase or PIN",
        )));
        let peek_btn = gtk4::Button::from_icon_name("view-reveal-symbolic");
        peek_btn.add_css_class("nd-pill-btn");
        peek_btn.set_tooltip_text(Some(tr(loc, "显示或隐藏输入内容", "Show or hide passphrase")));
        entry_row.append(&secret_entry);
        entry_row.append(&peek_btn);
        card.append(&entry_row);

        let caps_label = gtk4::Label::new(Some(tr(
            loc,
            "大写锁定已开启",
            "Caps Lock is on",
        )));
        caps_label.add_css_class("nd-dim-label");
        caps_label.set_xalign(0.0);
        caps_label.set_visible(false);
        card.append(&caps_label);

        let error_label = gtk4::Label::new(None);
        error_label.add_css_class("nd-error-text");
        error_label.set_wrap(true);
        error_label.set_xalign(0.0);
        error_label.set_visible(false);
        card.append(&error_label);

        let btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        btn_row.set_halign(gtk4::Align::End);
        let cancel_btn = gtk4::Button::with_label(tr(loc, "拒绝并取消", "Deny"));
        cancel_btn.add_css_class("nd-pill-btn");
        let approve_btn = gtk4::Button::with_label(tr(loc, "验证并放行", "Approve"));
        approve_btn.add_css_class("nd-pill-btn");
        approve_btn.add_css_class("nd-accent-btn");
        btn_row.append(&cancel_btn);
        btn_row.append(&approve_btn);
        card.append(&btn_row);

        scrim.append(&card);
        window.set_child(Some(&scrim));
        window.set_visible(false);

        install_reliable_focus_grab(&window, &secret_entry, &pending_focus);

        // Toggle passphrase visibility
        {
            let entry_c = secret_entry.clone();
            let peek_c = peek_btn.clone();
            peek_btn.connect_clicked(move |_| {
                let next_vis = !EntryExt::is_visible(&entry_c);
                entry_c.set_visibility(next_vis);
                peek_c.set_icon_name(if next_vis {
                    "view-conceal-symbolic"
                } else {
                    "view-reveal-symbolic"
                });
            });
        }

        // CapsLock indicator
        if let Some(display) = gdk4::Display::default()
            && let Some(seat) = display.default_seat()
            && let Some(kbd) = seat.keyboard()
        {
            let caps_c = caps_label.clone();
            let kbd_c = kbd.clone();
            kbd.connect_caps_lock_state_notify(move |_| {
                caps_c.set_visible(kbd_c.is_caps_locked());
            });
        }

        // Submit handler (Enter or Approve button)
        let do_submit: Rc<dyn Fn()> = {
            let active_c = Rc::clone(&active_request);
            let entry_c = secret_entry.clone();
            let err_c = error_label.clone();
            let tx_c = ui_tx.clone();
            let loc_c = Rc::clone(&locale);
            Rc::new(move || {
                let req_opt = active_c.borrow().clone();
                let Some(req) = req_opt else { return };
                let bytes = entry_c.text().as_bytes().to_vec();
                entry_c.set_text("");
                if bytes.is_empty() && !req.fprintd_enrolled {
                    err_c.set_text(tr(
                        loc_c.get(),
                        "请输入验证口令或使用指纹",
                        "Enter a passphrase or use fingerprint",
                    ));
                    err_c.set_visible(true);
                    return;
                }
                err_c.set_visible(false);
                let _ = tx_c.send(UiEvent::SubmitPasskeyAuth {
                    request_id: req.request_id,
                    secret: SecretBytes::new(bytes),
                });
            })
        };
        {
            let s1 = Rc::clone(&do_submit);
            approve_btn.connect_clicked(move |_| s1());
            let s2 = Rc::clone(&do_submit);
            secret_entry.connect_activate(move |_| s2());
        }

        // Cancel handler (Cancel button or Esc)
        let do_cancel: Rc<dyn Fn()> = {
            let active_c = Rc::clone(&active_request);
            let entry_c = secret_entry.clone();
            let tx_c = ui_tx;
            Rc::new(move || {
                entry_c.set_text("");
                if let Some(req) = active_c.borrow().clone() {
                    let _ = tx_c.send(UiEvent::CancelPasskeyPrompt {
                        request_id: req.request_id,
                    });
                }
            })
        };
        {
            let c1 = Rc::clone(&do_cancel);
            cancel_btn.connect_clicked(move |_| c1());
        }
        let key_ctrl = gtk4::EventControllerKey::new();
        {
            let c2 = do_cancel;
            key_ctrl.connect_key_pressed(move |_, key, _, _| {
                if key == gdk4::Key::Escape {
                    c2();
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
        }
        window.add_controller(key_ctrl);

        Self {
            window,
            title_label,
            subtitle_label,
            target_key_label,
            target_val_label,
            account_key_label,
            account_val_label,
            meta_label,
            bio_hint_label,
            secret_entry,
            peek_btn,
            caps_label,
            error_label,
            cancel_btn,
            approve_btn,
            active_request,
            locale,
            pending_focus,
        }
    }

    pub fn grab_initial_focus(&self) {
        trigger_reliable_focus_grab(&self.secret_entry, &self.pending_focus);
    }

    pub fn set_locale(&self, loc: UiLocale) {
        self.locale.set(loc);
        self.window.set_title(Some(tr(
            loc,
            "NiriDesk 通行密钥验证",
            "NiriDesk Passkey Verification",
        )));
        self.target_key_label
            .set_text(tr(loc, "请求来源", "Origin"));
        self.account_key_label
            .set_text(tr(loc, "账户标识", "Account"));
        self.bio_hint_label.set_text(tr(
            loc,
            "已检测到指纹识别，可轻触传感器或输入密码验证",
            "Fingerprint sensor ready — touch sensor or enter passphrase",
        ));
        self.secret_entry.set_placeholder_text(Some(tr(
            loc,
            "输入金库口令或会话密码",
            "Enter vault passphrase or PIN",
        )));
        self.peek_btn
            .set_tooltip_text(Some(tr(loc, "显示或隐藏输入内容", "Show or hide passphrase")));
        self.caps_label.set_text(tr(loc, "大写锁定已开启", "Caps Lock is on"));
        self.cancel_btn.set_label(tr(loc, "拒绝并取消", "Deny"));
        self.approve_btn.set_label(tr(loc, "验证并放行", "Approve"));
        if let Some(req) = self.active_request.borrow().clone() {
            self.apply_kind_copy(loc, req.kind);
        } else {
            self.title_label
                .set_text(tr(loc, "通行密钥安全确认", "Passkey Verification"));
            self.subtitle_label.set_text(tr(
                loc,
                "请确认此身份签名请求并完成验证",
                "Confirm this signing request and verify your identity",
            ));
        }
    }

    fn apply_kind_copy(&self, loc: UiLocale, kind: PasskeyPromptKind) {
        let (title, sub) = match kind {
            PasskeyPromptKind::MakeCredential => (
                tr(loc, "创建新通行密钥", "Create Passkey"),
                tr(
                    loc,
                    "应用程序请求在本地安全金库中生成并保存新通行密钥",
                    "An application requested creating a new passkey in your vault",
                ),
            ),
            PasskeyPromptKind::GetAssertion => (
                tr(loc, "通行密钥登录确认", "Sign In With Passkey"),
                tr(
                    loc,
                    "请确认目标域名与账户信息无误后再批准签名",
                    "Verify the origin and account before approving this assertion",
                ),
            ),
            PasskeyPromptKind::SshSign => (
                tr(loc, "SSH 密钥签名确认", "Approve SSH Signature"),
                tr(
                    loc,
                    "本地 SSH 客户端请求使用安全密钥完成挑战签名",
                    "A local SSH client requested signing a challenge with your key",
                ),
            ),
        };
        self.title_label.set_text(title);
        self.subtitle_label.set_text(sub);
    }

    pub fn is_open(&self) -> bool {
        self.active_request.borrow().is_some()
    }

    pub fn active_request_id(&self) -> Option<String> {
        self.active_request
            .borrow()
            .as_ref()
            .map(|r| r.request_id.clone())
    }

    pub fn matches_request(&self, request_id: &str) -> bool {
        self.active_request
            .borrow()
            .as_ref()
            .is_some_and(|r| r.request_id == request_id)
    }

    pub fn populate_prompt(&self, req: PasskeyPromptRequest) {
        let loc = self.locale.get();
        self.apply_kind_copy(loc, req.kind);
        self.target_val_label.set_text(&req.rp_id_or_label);
        self.account_val_label.set_text(&req.account_or_fingerprint);
        self.meta_label
            .set_text(&format!("{} · {}", req.algorithm_label, req.backend_label));
        self.bio_hint_label.set_visible(req.fprintd_enrolled);
        self.secret_entry.set_text("");
        self.secret_entry.set_visibility(false);
        self.peek_btn.set_icon_name("view-reveal-symbolic");
        self.error_label.set_visible(false);
        *self.active_request.borrow_mut() = Some(req);
    }

    pub fn clear_prompt_state(&self) -> Option<String> {
        self.secret_entry.set_text("");
        self.error_label.set_visible(false);
        self.pending_focus.set(false);
        self.active_request.borrow_mut().take().map(|r| r.request_id)
    }

    pub fn handle_auth_finished(
        &self,
        request_id: &str,
        authorized: bool,
        error: Option<&str>,
    ) -> bool {
        if !self.matches_request(request_id) {
            return false;
        }
        if authorized {
            return true;
        }
        let loc = self.locale.get();
        let msg = error.unwrap_or_else(|| {
            tr(loc, "验证未通过，请重试或取消", "Verification failed; try again or cancel")
        });
        self.error_label.set_text(msg);
        self.error_label.set_visible(true);
        self.grab_initial_focus();
        false
    }
}
