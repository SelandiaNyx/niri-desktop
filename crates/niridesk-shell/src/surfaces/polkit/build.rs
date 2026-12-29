//! GTK4 layer-shell widget construction and weak-ref signal wiring for [`PolkitDialogSurface`].
//!
//! Responsibilities:
//! - Build the screencast-blocked `niridesk-polkit` modal dialog layout and accessible metadata.
//! - Wire submit, cancel, password-peek, close-request, and Caps Lock key listeners strictly
//!   through [`WeakPolkitWidgets`] / `glib::WeakRef` to prevent strong widget reference cycles.
//! - Transfer password bytes via zeroized [`SecretBytes`] and immediately clear the GTK `Entry`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use niridesk_ipc::UiLocale;
use niridesk_sys::PolkitAuthPrompt;
use tokio::sync::mpsc::UnboundedSender;

use super::state_sync::{
    clear_polkit_prompt_widgets, sync_capslock_banner, sync_peek_button_visual,
};
use super::{
    COPY_CANCEL_LABEL, COPY_CANCEL_TOOLTIP, COPY_CAPSLOCK_ACTIVE, COPY_DEFAULT_ACTION,
    COPY_DEFAULT_MESSAGE, COPY_DEFAULT_USER, COPY_DIALOG_TITLE, COPY_EMPTY_PASSWORD_ERR,
    COPY_PASSWORD_TOOLTIP, COPY_PEEK_SHOW, COPY_SUBMIT_LABEL, COPY_SUBMIT_TOOLTIP,
    COPY_SUBMIT_VERIFYING, COPY_USER_TOOLTIP, COPY_WINDOW_TITLE, PolkitDialogSurface,
    WeakPolkitWidgets, set_tip_and_a11y, tr_pair,
};
use crate::state::{SecretBytes, ShellModel, UiEvent};
use crate::surfaces::{init_layer_window, install_reliable_focus_grab};

pub(super) fn build_polkit_dialog_surface(
    app: &gtk4::Application,
    model: &ShellModel,
    ui_tx: UnboundedSender<UiEvent>,
) -> PolkitDialogSurface {
    let loc = model.locale();
    let window = gtk4::ApplicationWindow::new(app);
    window.set_title(Some(tr_pair(loc, COPY_WINDOW_TITLE)));
    init_layer_window(&window, "niridesk-polkit", Layer::Overlay, KeyboardMode::Exclusive);

    if crate::wayland_bridge::layer_shell_supported() {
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
    let title_label = gtk4::Label::new(Some(tr_pair(loc, COPY_DIALOG_TITLE)));
    title_label.add_css_class("nd-section-title");
    hdr.append(&shield);
    hdr.append(&title_label);
    card.append(&hdr);

    let message_label = gtk4::Label::new(Some(tr_pair(loc, COPY_DEFAULT_MESSAGE)));
    message_label.set_wrap(true);
    message_label.set_xalign(0.0);
    card.append(&message_label);

    let action_label = gtk4::Label::new(Some(tr_pair(loc, COPY_DEFAULT_ACTION)));
    action_label.add_css_class("nd-code-preview");
    action_label.set_xalign(0.0);
    action_label.set_ellipsize(pango::EllipsizeMode::Middle);
    card.append(&action_label);

    let user_dropdown = gtk4::DropDown::from_strings(&[tr_pair(loc, COPY_DEFAULT_USER)]);
    set_tip_and_a11y(&user_dropdown, tr_pair(loc, COPY_USER_TOOLTIP));
    card.append(&user_dropdown);

    let pw_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let password_entry = gtk4::Entry::new();
    password_entry.add_css_class("nd-omniray-entry");
    password_entry.set_visibility(false);
    password_entry.set_input_purpose(gtk4::InputPurpose::Password);
    password_entry.set_hexpand(true);
    let pw_tip = tr_pair(loc, COPY_PASSWORD_TOOLTIP);
    password_entry.set_placeholder_text(Some(pw_tip));
    set_tip_and_a11y(&password_entry, pw_tip);

    let peek_btn = gtk4::Button::from_icon_name("view-reveal-symbolic");
    peek_btn.add_css_class("nd-icon-btn");
    peek_btn.set_cursor_from_name(Some("pointer"));
    set_tip_and_a11y(&peek_btn, tr_pair(loc, COPY_PEEK_SHOW));
    pw_row.append(&password_entry);
    pw_row.append(&peek_btn);
    card.append(&pw_row);

    let caps_label = gtk4::Label::new(Some(tr_pair(loc, COPY_CAPSLOCK_ACTIVE)));
    for cls in ["nd-caps-banner", "nd-badge", "nd-badge-warn"] {
        caps_label.add_css_class(cls);
    }
    caps_label.set_halign(gtk4::Align::Start);
    caps_label.set_visible(false);
    card.append(&caps_label);

    let error_label = gtk4::Label::new(None);
    error_label.add_css_class("nd-caption");
    error_label.add_css_class("error");
    error_label.set_wrap(true);
    error_label.set_max_width_chars(52);
    error_label.set_visible(false);
    error_label.set_xalign(0.0);
    card.append(&error_label);

    let btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let cancel_btn = gtk4::Button::with_label(tr_pair(loc, COPY_CANCEL_LABEL));
    cancel_btn.add_css_class("nd-action-btn");
    cancel_btn.set_hexpand(true);
    cancel_btn.set_cursor_from_name(Some("pointer"));
    set_tip_and_a11y(&cancel_btn, tr_pair(loc, COPY_CANCEL_TOOLTIP));

    let submit_btn = gtk4::Button::new();
    submit_btn.add_css_class("nd-action-btn");
    submit_btn.add_css_class("primary");
    submit_btn.set_hexpand(true);
    submit_btn.set_cursor_from_name(Some("pointer"));
    let submit_inner = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    submit_inner.set_halign(gtk4::Align::Center);
    let verify_spinner = gtk4::Spinner::new();
    verify_spinner.set_visible(false);
    let submit_label = gtk4::Label::new(Some(tr_pair(loc, COPY_SUBMIT_LABEL)));
    submit_inner.append(&verify_spinner);
    submit_inner.append(&submit_label);
    submit_btn.set_child(Some(&submit_inner));
    set_tip_and_a11y(&submit_btn, tr_pair(loc, COPY_SUBMIT_TOOLTIP));

    btn_row.append(&cancel_btn);
    btn_row.append(&submit_btn);
    card.append(&btn_row);
    scrim.append(&card);
    window.set_child(Some(&scrim));

    install_reliable_focus_grab(&window, &password_entry, &pending_focus);

    let active_prompt: Rc<RefCell<Option<PolkitAuthPrompt>>> = Rc::new(RefCell::new(None));
    let weak_widgets = WeakPolkitWidgets::from_widgets(
        &user_dropdown, &password_entry, &peek_btn, &caps_label,
        &error_label, &submit_btn, &submit_label, &verify_spinner,
    );
    wire_polkit_signals(
        &window, &password_entry, &peek_btn, &cancel_btn, &submit_btn,
        &weak_widgets, &active_prompt, &locale, ui_tx,
    );

    PolkitDialogSurface {
        window, title_label, message_label, action_label, user_dropdown,
        password_entry, peek_btn, caps_label, error_label, cancel_btn,
        submit_btn, submit_label, verify_spinner, active_prompt, locale, pending_focus,
    }
}

// One-shot Polkit widget signal wiring (9 args) avoids a single-use builder bundle.
#[allow(clippy::too_many_arguments)]
fn wire_polkit_signals(
    window: &gtk4::ApplicationWindow,
    password_entry: &gtk4::Entry,
    peek_btn: &gtk4::Button,
    cancel_btn: &gtk4::Button,
    submit_btn: &gtk4::Button,
    weak_widgets: &WeakPolkitWidgets,
    active_prompt: &Rc<RefCell<Option<PolkitAuthPrompt>>>,
    locale: &Rc<Cell<UiLocale>>,
    ui_tx: UnboundedSender<UiEvent>,
) {
    {
        let pw_weak = weak_widgets.password_entry.clone();
        let loc_ref = Rc::clone(locale);
        peek_btn.connect_clicked(move |btn| {
            let Some(pw_ref) = pw_weak.upgrade() else { return };
            let next_vis = !gtk4::prelude::EntryExt::is_visible(&pw_ref);
            pw_ref.set_visibility(next_vis);
            sync_peek_button_visual(btn, next_vis, loc_ref.get());
        });
    }

    let trigger_submit = make_submit_handler(
        Rc::clone(active_prompt), weak_widgets.clone(), Rc::clone(locale), ui_tx.clone(),
    );
    {
        let ts = trigger_submit.clone();
        submit_btn.connect_clicked(move |_| ts());
    }
    {
        let err_weak = weak_widgets.error_label.clone();
        password_entry.connect_changed(move |_| {
            if let Some(err_ref) = err_weak.upgrade()
                && err_ref.is_visible()
            {
                err_ref.set_visible(false);
            }
        });
    }
    {
        let ts = trigger_submit;
        password_entry.connect_activate(move |_| ts());
    }

    let trigger_cancel = make_cancel_handler(
        Rc::clone(active_prompt), weak_widgets.clone(), Rc::clone(locale), ui_tx,
    );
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

    let key_ctrl = gtk4::EventControllerKey::new();
    key_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
    let caps_press = weak_widgets.caps_label.clone();
    let loc_press = Rc::clone(locale);
    key_ctrl.connect_key_pressed(move |_, keyval, _, state| {
        let caps_active = if keyval == gdk4::Key::Caps_Lock {
            !state.contains(gdk4::ModifierType::LOCK_MASK)
        } else {
            state.contains(gdk4::ModifierType::LOCK_MASK)
        };
        if let Some(caps_ref) = caps_press.upgrade() {
            sync_capslock_banner(&caps_ref, caps_active, loc_press.get());
        }
        if keyval == gdk4::Key::Escape {
            trigger_cancel();
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    let caps_rel = weak_widgets.caps_label.clone();
    let loc_rel = Rc::clone(locale);
    key_ctrl.connect_key_released(move |_, _, _, state| {
        if let Some(caps_ref) = caps_rel.upgrade() {
            sync_capslock_banner(
                &caps_ref,
                state.contains(gdk4::ModifierType::LOCK_MASK),
                loc_rel.get(),
            );
        }
    });
    window.add_controller(key_ctrl);
}

fn make_submit_handler(
    prompt_ref: Rc<RefCell<Option<PolkitAuthPrompt>>>,
    w: WeakPolkitWidgets,
    loc_c: Rc<Cell<UiLocale>>,
    tx_c: UnboundedSender<UiEvent>,
) -> Rc<dyn Fn()> {
    Rc::new(move || {
        let (Some(dd), Some(pw), Some(sub), Some(sub_lbl), Some(spin), Some(err)) = (
            w.user_dropdown.upgrade(),
            w.password_entry.upgrade(),
            w.submit_btn.upgrade(),
            w.submit_label.upgrade(),
            w.verify_spinner.upgrade(),
            w.error_label.upgrade(),
        ) else {
            return;
        };
        if !sub.is_sensitive() {
            return;
        }
        let Some(prompt) = prompt_ref.borrow().clone() else {
            return;
        };
        let pw_text = pw.text();
        if pw_text.is_empty() {
            err.set_text(tr_pair(loc_c.get(), COPY_EMPTY_PASSWORD_ERR));
            err.set_visible(true);
            let _ = pw.grab_focus();
            return;
        }
        // Select verbatim username from the raw prompt; dropdown holds sanitized labels only.
        let sel_idx = dd.selected() as usize;
        let username = prompt
            .candidate_users
            .get(sel_idx)
            .cloned()
            .unwrap_or_else(|| prompt.default_user.clone());
        let pw_bytes = SecretBytes::new(pw_text.as_bytes().to_vec());
        drop(pw_text);
        pw.set_text("");
        sub.set_sensitive(false);
        sub_lbl.set_text(tr_pair(loc_c.get(), COPY_SUBMIT_VERIFYING));
        spin.set_visible(true);
        spin.start();
        err.set_visible(false);

        let _ = tx_c.send(UiEvent::SubmitPolkitAuth {
            username,
            cookie: prompt.cookie,
            password: pw_bytes,
        });
    })
}

fn make_cancel_handler(
    prompt_ref: Rc<RefCell<Option<PolkitAuthPrompt>>>,
    w: WeakPolkitWidgets,
    loc_c: Rc<Cell<UiLocale>>,
    tx_c: UnboundedSender<UiEvent>,
) -> Rc<dyn Fn()> {
    Rc::new(move || {
        let cookie = match (
            w.password_entry.upgrade(),
            w.peek_btn.upgrade(),
            w.caps_label.upgrade(),
            w.error_label.upgrade(),
            w.verify_spinner.upgrade(),
            w.submit_label.upgrade(),
            w.submit_btn.upgrade(),
        ) {
            (Some(pw), Some(peek), Some(caps), Some(err), Some(spin), Some(sub_lbl), Some(sub)) => {
                clear_polkit_prompt_widgets(
                    &prompt_ref, &pw, &peek, &caps, &err, &spin, &sub_lbl, &sub, loc_c.get(),
                )
            }
            // Widgets already torn down: still release any active cookie back to polkitd.
            _ => prompt_ref.borrow_mut().take().map(|p| p.cookie),
        };
        if let Some(cookie) = cookie {
            let _ = tx_c.send(UiEvent::CancelPolkitPrompt { cookie });
        }
    })
}
