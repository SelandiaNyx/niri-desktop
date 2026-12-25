//! Saved SSH & FIDO2 SK keys list section for `"pkg-passkey-vault"`.
//!
//! What this file owns:
//! - Rendering the SSH & SK keys header with the "New SSH Key" creation trigger.
//! - Rendering each key row with one-click public-key copy and passphrase-gated deletion.
//!
//! What this file does NOT own:
//! - Saved WebAuthn passkeys (`passkeys.rs`).
//! - Encrypted `.ndvault` backup flows (`backup_disclosure.rs`).
//!
//! Cycle & safety invariants:
//! - Keeps clipboard copy enabled in `read_only_mode` while disabling create/delete mutations.
//! - Captures `ctx.card_w` (`glib::WeakRef`) and `ctx.weak_refresh` (`WeakRefreshSlot`) to avoid
//!   strong reference cycles back to the card or refresh closure.
//! - Runs all Argon2id derivation and vault disk I/O inside `tokio::task::spawn_blocking`.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_sys::passkey::{PasskeyVaultStore, create_ssh_key, default_passkey_vault_path};

use super::super::super::dialogs::{prompt_new_ssh_key_dialog, prompt_passphrase_dialog};
use super::super::PasskeyUiSnapshot;
use super::{
    VaultActionCtx, disable_if_readonly, invoke_refresh, open_or_create_vault_with_passphrase,
};
use crate::domains::{build_empty_state, build_list, build_list_row, make_pill_button};

pub(in crate::domains::packages_security::passkey_vault::vault_card) fn append_ssh_keys_section(
    db: &gtk4::Box,
    snap: &PasskeyUiSnapshot,
    ctx: &VaultActionCtx,
) {
    let loc = ctx.loc;
    let ssh_hdr_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let ssh_hdr = gtk4::Label::new(Some(tr(loc, "SSH 与 FIDO2 密钥", "SSH & SK Keys")));
    ssh_hdr.add_css_class("nd-group-label");
    ssh_hdr.set_xalign(0.0);
    ssh_hdr.set_hexpand(true);
    let add_ssh_btn = make_pill_button(tr(loc, "新建 SSH 密钥", "New SSH Key"), true);
    disable_if_readonly(&add_ssh_btn, ctx.rt.read_only_mode, loc);
    {
        let c = ctx.clone();
        add_ssh_btn.connect_clicked(move |_| {
            if c.rt.read_only_mode {
                return;
            }
            let Some(card_s) = c.card_w.upgrade() else {
                return;
            };
            let c_in = c.clone();
            prompt_new_ssh_key_dialog(&card_s, loc, move |comment, alg, pw| {
                let c_done = c_in.clone();
                c_in.coord.spawn_scoped(
                    &c_in.rt,
                    async move {
                        tokio::task::spawn_blocking(move || -> Result<(), String> {
                            let vp = default_passkey_vault_path().map_err(|e| e.to_string())?;
                            let mut v = open_or_create_vault_with_passphrase(&vp, &pw)?;
                            create_ssh_key(&mut v, &comment, alg, None)
                                .map_err(|e| e.to_string())?;
                            v.save().map_err(|e| e.to_string())
                        })
                        .await
                        .unwrap_or_else(|e| Err(e.to_string()))
                    },
                    move |res| match res {
                        Ok(()) => {
                            (c_done.status_cb)(tr(
                                loc,
                                "已生成并加密保存 SSH 密钥",
                                "Created and saved SSH key",
                            ));
                            invoke_refresh(&c_done.weak_refresh);
                        }
                        Err(e) => (c_done.status_cb)(&e),
                    },
                );
            });
        });
    }
    ssh_hdr_row.append(&ssh_hdr);
    ssh_hdr_row.append(&add_ssh_btn);
    db.append(&ssh_hdr_row);

    if snap.public_index.ssh_keys.is_empty() {
        db.append(&build_empty_state(
            "utilities-terminal-symbolic",
            tr(loc, "尚无 SSH 密钥", "No SSH keys yet"),
            tr(
                loc,
                "点击新建按钮即可生成本地加密 Ed25519 或 SK 密钥",
                "Create an encrypted local Ed25519 or SK key above",
            ),
        ));
        return;
    }

    let list = build_list();
    for rec in &snap.public_index.ssh_keys {
        let row = build_list_row(
            Some("utilities-terminal-symbolic"),
            &rec.comment,
            Some(&rec.fingerprint_sha256),
            false,
        );
        row.title.add_css_class("nd-user-content");
        if let Some(sub) = &row.subtitle {
            sub.add_css_class("nd-user-content");
        }
        let copy_btn = make_pill_button(tr(loc, "复制公钥", "Copy"), false);
        let pub_line = rec.public_key_openssh.clone();
        let st_cp = Rc::clone(&ctx.status_cb);
        copy_btn.connect_clicked(move |_| {
            if let Some(disp) = gdk4::Display::default() {
                disp.clipboard().set_text(&pub_line);
                st_cp(tr(loc, "已复制 SSH 公钥到剪贴板", "Copied SSH public key"));
            }
        });
        let del_btn = make_pill_button(tr(loc, "删除", "Delete"), false);
        disable_if_readonly(&del_btn, ctx.rt.read_only_mode, loc);
        let kid = rec.key_id.clone();
        let c = ctx.clone();
        del_btn.connect_clicked(move |_| {
            if c.rt.read_only_mode {
                return;
            }
            let Some(card_d) = c.card_w.upgrade() else {
                return;
            };
            let kid_c = kid.clone();
            let c_in = c.clone();
            prompt_passphrase_dialog(
                &card_d,
                loc,
                tr(loc, "删除 SSH 密钥", "Delete SSH Key"),
                tr(
                    loc,
                    "请输入金库口令以删除该密钥",
                    "Enter vault passphrase to delete this key",
                ),
                tr(loc, "确认删除", "Delete"),
                move |pw| {
                    let c_done = c_in.clone();
                    c_in.coord.spawn_scoped(
                        &c_in.rt,
                        async move {
                            tokio::task::spawn_blocking(move || -> Result<(), String> {
                                let vp =
                                    default_passkey_vault_path().map_err(|e| e.to_string())?;
                                let mut v = PasskeyVaultStore::open_with_passphrase(&vp, &pw)
                                    .map_err(|e| e.to_string())?;
                                v.delete_ssh_key(&kid_c).map_err(|e| e.to_string())?;
                                v.save().map_err(|e| e.to_string())
                            })
                            .await
                            .unwrap_or_else(|e| Err(e.to_string()))
                        },
                        move |res| match res {
                            Ok(()) => {
                                (c_done.status_cb)(tr(loc, "已删除 SSH 密钥", "SSH key deleted"));
                                invoke_refresh(&c_done.weak_refresh);
                            }
                            Err(e) => (c_done.status_cb)(&e),
                        },
                    );
                },
            );
        });
        row.trailing.append(&copy_btn);
        row.trailing.append(&del_btn);
        list.append(&row.root);
    }
    db.append(&list);
}
