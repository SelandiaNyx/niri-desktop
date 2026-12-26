//! Clean GTK 4.12 modal input dialogs for the Studio `"pkg-passkey-vault"` card.
//!
//! - **What this file owns**: Passphrase prompt, new SSH key modal, new passkey modal, and
//!   encrypted `.ndvault` backup path/passphrase dialog.
//! - **Explicitly does NOT own**: Vault crypto or blocking I/O (callers dispatch submissions off
//!   the GTK main thread via `coord.spawn_scoped` + `spawn_blocking`).
//! - **Safety invariants**: Clears every password `gtk4::Entry` immediately on submit/cancel and
//!   uses pure single-language `tr(loc, zh, en)` copy.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::passkey::{PasskeyAlgorithm, SshKeyAlgorithm};

use crate::domains::{build_segmented, make_pill_button};

fn parent_window_of(widget: &impl IsA<gtk4::Widget>) -> Option<gtk4::Window> {
    widget.root().and_then(|r| r.downcast::<gtk4::Window>().ok())
}

fn new_modal_dialog(anchor: &impl IsA<gtk4::Widget>, title: &str, width: i32) -> (gtk4::Window, gtk4::Box) {
    let win = gtk4::Window::builder()
        .title(title)
        .modal(true)
        .resizable(false)
        .default_width(width)
        .build();
    if let Some(p) = parent_window_of(anchor) {
        win.set_transient_for(Some(&p));
    }
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    root.set_margin_top(16);
    root.set_margin_bottom(16);
    root.set_margin_start(16);
    root.set_margin_end(16);
    win.set_child(Some(&root));
    (win, root)
}

fn bind_escape_close(win: &gtk4::Window) {
    let ctrl = gtk4::EventControllerKey::new();
    let w_weak = win.downgrade();
    ctrl.connect_key_pressed(move |_, key, _, _| {
        if key == gdk4::Key::Escape {
            if let Some(w) = w_weak.upgrade() {
                w.close();
            }
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    win.add_controller(ctrl);
}

fn make_secret_entry(placeholder: &str) -> gtk4::Entry {
    let entry = gtk4::Entry::new();
    entry.set_visibility(false);
    entry.set_hexpand(true);
    entry.set_placeholder_text(Some(placeholder));
    entry
}

/// Prompt the user for a vault passphrase (never retained after dialog closes).
pub(super) fn prompt_passphrase_dialog(
    anchor: &impl IsA<gtk4::Widget>,
    loc: UiLocale,
    title: &str,
    subtitle: &str,
    confirm_label: &str,
    on_submit: impl FnOnce(Vec<u8>) + 'static,
) {
    let (win, root) = new_modal_dialog(anchor, title, 400);
    let sub = gtk4::Label::new(Some(subtitle));
    sub.add_css_class("nd-caption");
    sub.set_wrap(true);
    sub.set_xalign(0.0);
    root.append(&sub);

    let pw = make_secret_entry(tr(loc, "输入金库口令", "Enter vault passphrase"));
    root.append(&pw);

    let err = gtk4::Label::new(None);
    err.add_css_class("nd-error-text");
    err.set_xalign(0.0);
    err.set_visible(false);
    root.append(&err);

    let btns = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    btns.set_halign(gtk4::Align::End);
    let cancel = make_pill_button(tr(loc, "取消", "Cancel"), false);
    let ok = make_pill_button(confirm_label, true);
    btns.append(&cancel);
    btns.append(&ok);
    root.append(&btns);

    let cb_slot = Rc::new(RefCell::new(Some(on_submit)));
    let do_ok: Rc<dyn Fn()> = {
        let w_weak = win.downgrade();
        let pw_w = pw.downgrade();
        let err_w = err.downgrade();
        let cb_c = Rc::clone(&cb_slot);
        Rc::new(move || {
            let Some(pw_c) = pw_w.upgrade() else {
                return;
            };
            let bytes = pw_c.text().as_bytes().to_vec();
            if bytes.is_empty() {
                if let Some(err_c) = err_w.upgrade() {
                    err_c.set_text(tr(loc, "口令不能为空", "Passphrase cannot be empty"));
                    err_c.set_visible(true);
                }
                return;
            }
            pw_c.set_text("");
            if let Some(w) = w_weak.upgrade() {
                w.close();
            }
            if let Some(f) = cb_c.borrow_mut().take() {
                f(bytes);
            }
        })
    };
    {
        let w_weak = win.downgrade();
        let pw_w = pw.downgrade();
        cancel.connect_clicked(move |_| {
            if let Some(pw_c) = pw_w.upgrade() {
                pw_c.set_text("");
            }
            if let Some(w) = w_weak.upgrade() {
                w.close();
            }
        });
    }
    let ok1 = Rc::clone(&do_ok);
    ok.connect_clicked(move |_| ok1());
    let ok2 = do_ok;
    pw.connect_activate(move |_| ok2());
    bind_escape_close(&win);
    win.present();
    pw.grab_focus();
}

/// Modal collecting parameters to generate a new `ssh-ed25519` or `sk-ssh-ed25519` key.
pub(super) fn prompt_new_ssh_key_dialog(
    anchor: &impl IsA<gtk4::Widget>,
    loc: UiLocale,
    on_submit: impl FnOnce(String, SshKeyAlgorithm, Vec<u8>) + 'static,
) {
    let (win, root) = new_modal_dialog(
        anchor,
        tr(loc, "新建 SSH 安全密钥", "Create New SSH Key"),
        420,
    );
    let comment_entry = gtk4::Entry::new();
    comment_entry.set_placeholder_text(Some(tr(loc, "密钥备注名称", "Key comment or label")));
    root.append(&comment_entry);

    let alg_cell = Rc::new(RefCell::new(SshKeyAlgorithm::SshEd25519));
    let alg_c = Rc::clone(&alg_cell);
    let seg = build_segmented(
        &[
            (SshKeyAlgorithm::SshEd25519, "ssh-ed25519", None),
            (SshKeyAlgorithm::SkSshEd25519, "sk-ssh-ed25519", None),
        ],
        SshKeyAlgorithm::SshEd25519,
        move |v| *alg_c.borrow_mut() = v,
    );
    root.append(&seg.container);

    let pw = make_secret_entry(tr(loc, "输入金库口令（首次将自动建库）", "Vault passphrase (creates vault if missing)"));
    root.append(&pw);

    let err = gtk4::Label::new(None);
    err.add_css_class("nd-error-text");
    err.set_xalign(0.0);
    err.set_visible(false);
    root.append(&err);

    let btns = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    btns.set_halign(gtk4::Align::End);
    let cancel = make_pill_button(tr(loc, "取消", "Cancel"), false);
    let ok = make_pill_button(tr(loc, "生成密钥", "Create Key"), true);
    btns.append(&cancel);
    btns.append(&ok);
    root.append(&btns);

    let cb_slot = Rc::new(RefCell::new(Some(on_submit)));
    let w_cancel_w = win.downgrade();
    let pw_cancel_w = pw.downgrade();
    cancel.connect_clicked(move |_| {
        if let Some(pw_c) = pw_cancel_w.upgrade() {
            pw_c.set_text("");
        }
        if let Some(w) = w_cancel_w.upgrade() {
            w.close();
        }
    });
    let w_ok_w = win.downgrade();
    let comment_ok_w = comment_entry.downgrade();
    let pw_ok_w = pw.downgrade();
    let err_ok_w = err.downgrade();
    ok.connect_clicked(move |_| {
        let (Some(comment_ok), Some(pw_ok)) = (comment_ok_w.upgrade(), pw_ok_w.upgrade()) else {
            return;
        };
        let comment = comment_ok.text().trim().to_string();
        let bytes = pw_ok.text().as_bytes().to_vec();
        if comment.is_empty() || bytes.is_empty() {
            if let Some(err_ok) = err_ok_w.upgrade() {
                err_ok.set_text(tr(
                    loc,
                    "请填写密钥备注和金库口令",
                    "Enter both a key comment and vault passphrase",
                ));
                err_ok.set_visible(true);
            }
            return;
        }
        pw_ok.set_text("");
        if let Some(w_ok) = w_ok_w.upgrade() {
            w_ok.close();
        }
        if let Some(f) = cb_slot.borrow_mut().take() {
            f(comment, *alg_cell.borrow(), bytes);
        }
    });
    bind_escape_close(&win);
    win.present();
    comment_entry.grab_focus();
}

/// Modal collecting parameters to register a new local WebAuthn passkey.
pub(super) fn prompt_new_passkey_dialog(
    anchor: &impl IsA<gtk4::Widget>,
    loc: UiLocale,
    on_submit: impl FnOnce(String, String, PasskeyAlgorithm, Vec<u8>) + 'static,
) {
    let (win, root) = new_modal_dialog(
        anchor,
        tr(loc, "注册本地通行密钥", "Register Local Passkey"),
        420,
    );
    let rp_entry = gtk4::Entry::new();
    rp_entry.set_placeholder_text(Some(tr(loc, "站点域名", "Origin hostname")));
    root.append(&rp_entry);

    let user_entry = gtk4::Entry::new();
    user_entry.set_placeholder_text(Some(tr(loc, "账户用户名", "Account username")));
    root.append(&user_entry);

    let alg_cell = Rc::new(RefCell::new(PasskeyAlgorithm::Es256));
    let alg_c = Rc::clone(&alg_cell);
    let seg = build_segmented(
        &[
            (PasskeyAlgorithm::Es256, "ES256", None),
            (PasskeyAlgorithm::Ed25519, "Ed25519", None),
        ],
        PasskeyAlgorithm::Es256,
        move |v| *alg_c.borrow_mut() = v,
    );
    root.append(&seg.container);

    let pw = make_secret_entry(tr(loc, "输入金库口令（首次将自动建库）", "Vault passphrase (creates vault if missing)"));
    root.append(&pw);

    let err = gtk4::Label::new(None);
    err.add_css_class("nd-error-text");
    err.set_xalign(0.0);
    err.set_visible(false);
    root.append(&err);

    let btns = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    btns.set_halign(gtk4::Align::End);
    let cancel = make_pill_button(tr(loc, "取消", "Cancel"), false);
    let ok = make_pill_button(tr(loc, "创建通行密钥", "Create Passkey"), true);
    btns.append(&cancel);
    btns.append(&ok);
    root.append(&btns);

    let cb_slot = Rc::new(RefCell::new(Some(on_submit)));
    let w_cancel_w = win.downgrade();
    let pw_cancel_w = pw.downgrade();
    cancel.connect_clicked(move |_| {
        if let Some(pw_c) = pw_cancel_w.upgrade() {
            pw_c.set_text("");
        }
        if let Some(w) = w_cancel_w.upgrade() {
            w.close();
        }
    });
    let w_ok_w = win.downgrade();
    let rp_ok_w = rp_entry.downgrade();
    let user_ok_w = user_entry.downgrade();
    let pw_ok_w = pw.downgrade();
    let err_ok_w = err.downgrade();
    ok.connect_clicked(move |_| {
        let (Some(rp_ok), Some(user_ok), Some(pw_ok)) =
            (rp_ok_w.upgrade(), user_ok_w.upgrade(), pw_ok_w.upgrade())
        else {
            return;
        };
        let rp = rp_ok.text().trim().to_string();
        let user = user_ok.text().trim().to_string();
        let bytes = pw_ok.text().as_bytes().to_vec();
        if rp.is_empty() || user.is_empty() || bytes.is_empty() {
            if let Some(err_ok) = err_ok_w.upgrade() {
                err_ok.set_text(tr(
                    loc,
                    "请完整填写域名、账户名与金库口令",
                    "Enter origin hostname, account username, and passphrase",
                ));
                err_ok.set_visible(true);
            }
            return;
        }
        pw_ok.set_text("");
        if let Some(w_ok) = w_ok_w.upgrade() {
            w_ok.close();
        }
        if let Some(f) = cb_slot.borrow_mut().take() {
            f(rp, user, *alg_cell.borrow(), bytes);
        }
    });
    bind_escape_close(&win);
    win.present();
    rp_entry.grab_focus();
}

/// Modal collecting backup file path and independent encryption passphrase for `.ndvault`.
pub(super) fn prompt_backup_dialog(
    anchor: &impl IsA<gtk4::Widget>,
    loc: UiLocale,
    is_import: bool,
    default_path: PathBuf,
    on_submit: impl FnOnce(PathBuf, Vec<u8>, Vec<u8>) + 'static,
) {
    let title = if is_import {
        tr(loc, "导入加密密钥备份", "Import Encrypted Backup")
    } else {
        tr(loc, "导出加密密钥备份", "Export Encrypted Backup")
    };
    let (win, root) = new_modal_dialog(anchor, title, 440);

    let path_entry = gtk4::Entry::new();
    path_entry.set_text(&default_path.to_string_lossy());
    root.append(&path_entry);

    let vault_pw = make_secret_entry(if is_import {
        tr(loc, "新本机金库口令", "New local vault passphrase")
    } else {
        tr(loc, "当前本机金库口令", "Current vault passphrase")
    });
    root.append(&vault_pw);

    let backup_pw = make_secret_entry(tr(loc, "独立备份加密口令", "Backup encryption passphrase"));
    root.append(&backup_pw);

    let err = gtk4::Label::new(None);
    err.add_css_class("nd-error-text");
    err.set_xalign(0.0);
    err.set_visible(false);
    root.append(&err);

    let btns = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    btns.set_halign(gtk4::Align::End);
    let cancel = make_pill_button(tr(loc, "取消", "Cancel"), false);
    let ok = make_pill_button(
        if is_import {
            tr(loc, "校验并导入", "Verify & Import")
        } else {
            tr(loc, "加密导出", "Export")
        },
        true,
    );
    btns.append(&cancel);
    btns.append(&ok);
    root.append(&btns);

    let cb_slot = Rc::new(RefCell::new(Some(on_submit)));
    let w_cancel_w = win.downgrade();
    let v_c_w = vault_pw.downgrade();
    let b_c_w = backup_pw.downgrade();
    cancel.connect_clicked(move |_| {
        if let Some(v_c) = v_c_w.upgrade() {
            v_c.set_text("");
        }
        if let Some(b_c) = b_c_w.upgrade() {
            b_c.set_text("");
        }
        if let Some(w) = w_cancel_w.upgrade() {
            w.close();
        }
    });
    let w_ok_w = win.downgrade();
    let path_ok_w = path_entry.downgrade();
    let vp_ok_w = vault_pw.downgrade();
    let bp_ok_w = backup_pw.downgrade();
    let err_ok_w = err.downgrade();
    ok.connect_clicked(move |_| {
        let (Some(path_ok), Some(vp_ok), Some(bp_ok)) =
            (path_ok_w.upgrade(), vp_ok_w.upgrade(), bp_ok_w.upgrade())
        else {
            return;
        };
        let p = PathBuf::from(path_ok.text().trim());
        let vp = vp_ok.text().as_bytes().to_vec();
        let bp = bp_ok.text().as_bytes().to_vec();
        if p.as_os_str().is_empty() || vp.is_empty() || bp.is_empty() {
            if let Some(err_ok) = err_ok_w.upgrade() {
                err_ok.set_text(tr(
                    loc,
                    "请填写备份路径与两组口令",
                    "Enter backup path and both passphrases",
                ));
                err_ok.set_visible(true);
            }
            return;
        }
        vp_ok.set_text("");
        bp_ok.set_text("");
        if let Some(w_ok) = w_ok_w.upgrade() {
            w_ok.close();
        }
        if let Some(f) = cb_slot.borrow_mut().take() {
            f(p, vp, bp);
        }
    });
    bind_escape_close(&win);
    win.present();
    backup_pw.grab_focus();
}
