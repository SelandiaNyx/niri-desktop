//! Passkey list, SSH/SK key list, and encrypted `.ndvault` backup disclosure for
//! `"pkg-passkey-vault"`.
//!
//! What this file owns:
//! - Rendering saved passkeys and SSH/SK keys with copy/revoke/delete/create actions.
//! - Rendering the progressive-disclosure Register Passkey / Export Backup / Import Backup strip.
//! - Breaking `card -> dynamic_box -> button -> strong card` cycles via `glib::WeakRef` and
//!   breaking `render_fn <-> trigger_refresh_slot` cycles via `WeakRefreshSlot`.
//! - Disabling mutation buttons in `runtime.read_only_mode` while keeping clipboard copy active.
//!
//! What this file does NOT own: posture tiles or SSH agent settings (`posture_and_settings.rs`).

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::passkey::{
    KdfParams, MakeCredentialRequest, MasterKeyBackend, PasskeyVaultStore,
    authenticator_make_credential, create_ssh_key, default_passkey_vault_path, random_bytes,
};

use super::super::dialogs::{
    prompt_backup_dialog, prompt_new_passkey_dialog, prompt_new_ssh_key_dialog,
    prompt_passphrase_dialog,
};
use super::{PasskeyUiSnapshot, WeakRefreshSlot, default_backup_path};
use crate::domains::{
    DomainCoordinator, build_disclosure, build_empty_state, build_list, build_list_row,
    make_pill_button,
};
use crate::runtime::StudioRuntime;

#[derive(Clone)]
pub(super) struct VaultActionCtx {
    pub(super) card_w: glib::WeakRef<gtk4::Box>,
    pub(super) rt: StudioRuntime,
    pub(super) coord: DomainCoordinator,
    pub(super) status_cb: Rc<dyn Fn(&str)>,
    pub(super) weak_refresh: WeakRefreshSlot,
    pub(super) loc: UiLocale,
}

fn invoke_refresh(weak: &WeakRefreshSlot) {
    if let Some(slot_rc) = weak.upgrade()
        && let Some(f) = slot_rc.borrow().as_ref()
    {
        f();
    }
}

fn disable_if_readonly(btn: &gtk4::Button, ro: bool, loc: UiLocale) {
    if ro {
        btn.set_sensitive(false);
        btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    }
}

pub(super) fn append_passkeys_section(
    db: &gtk4::Box,
    snap: &PasskeyUiSnapshot,
    ctx: &VaultActionCtx,
) {
    let loc = ctx.loc;
    let pk_hdr = gtk4::Label::new(Some(tr(loc, "已保存的通行密钥", "Saved Passkeys")));
    pk_hdr.add_css_class("nd-group-label");
    pk_hdr.set_xalign(0.0);
    db.append(&pk_hdr);

    if snap.public_index.passkeys.is_empty() {
        db.append(&build_empty_state(
            "security-high-symbolic",
            tr(loc, "尚无本地通行密钥", "No passkeys stored yet"),
            tr(
                loc,
                "可通过下方高级操作创建或导入加密备份",
                "Register one or import an encrypted backup below",
            ),
        ));
        return;
    }

    let list = build_list();
    for rec in &snap.public_index.passkeys {
        let row = build_list_row(
            Some("dialog-password-symbolic"),
            &rec.rp_id,
            Some(&format!(
                "{} · {} · #{}",
                rec.user_name,
                match rec.algorithm {
                    niridesk_sys::passkey::PasskeyAlgorithm::Es256 => "ES256",
                    niridesk_sys::passkey::PasskeyAlgorithm::Ed25519 => "Ed25519",
                },
                rec.sign_count
            )),
            false,
        );
        row.title.add_css_class("nd-user-content");
        if let Some(sub) = &row.subtitle {
            sub.add_css_class("nd-user-content");
        }
        let rev_btn = make_pill_button(tr(loc, "吊销", "Revoke"), false);
        disable_if_readonly(&rev_btn, ctx.rt.read_only_mode, loc);
        let cid = rec.credential_id_b64.clone();
        let c = ctx.clone();
        rev_btn.connect_clicked(move |_| {
            if c.rt.read_only_mode {
                return;
            }
            let Some(card_r) = c.card_w.upgrade() else {
                return;
            };
            let cid_c = cid.clone();
            let c_in = c.clone();
            prompt_passphrase_dialog(
                &card_r,
                loc,
                tr(loc, "吊销通行密钥", "Revoke Passkey"),
                tr(
                    loc,
                    "请输入金库口令以安全删除该凭据",
                    "Enter vault passphrase to revoke this credential",
                ),
                tr(loc, "确认吊销", "Revoke"),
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
                                v.revoke_passkey(&cid_c).map_err(|e| e.to_string())?;
                                v.save().map_err(|e| e.to_string())
                            })
                            .await
                            .unwrap_or_else(|e| Err(e.to_string()))
                        },
                        move |res| match res {
                            Ok(()) => {
                                (c_done.status_cb)(tr(loc, "已吊销通行密钥", "Passkey revoked"));
                                invoke_refresh(&c_done.weak_refresh);
                            }
                            Err(e) => (c_done.status_cb)(&e),
                        },
                    );
                },
            );
        });
        row.trailing.append(&rev_btn);
        list.append(&row.root);
    }
    db.append(&list);
}

pub(super) fn append_ssh_keys_section(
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
                            let mut v = if vp.is_file() {
                                PasskeyVaultStore::open_with_passphrase(&vp, &pw)
                            } else {
                                PasskeyVaultStore::create_with_passphrase(
                                    &vp,
                                    &pw,
                                    MasterKeyBackend::Argon2idPassphrase,
                                    KdfParams::production(),
                                )
                            }
                            .map_err(|e| e.to_string())?;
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

pub(super) fn append_advanced_backup_disclosure(db: &gtk4::Box, ctx: &VaultActionCtx) {
    let loc = ctx.loc;
    let adv_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    adv_box.set_margin_top(6);
    let reg_pk_btn = make_pill_button(tr(loc, "注册通行密钥", "Register Passkey"), false);
    let exp_btn = make_pill_button(tr(loc, "导出备份", "Export Backup"), false);
    let imp_btn = make_pill_button(tr(loc, "导入备份", "Import Backup"), false);
    for b in [&reg_pk_btn, &exp_btn, &imp_btn] {
        disable_if_readonly(b, ctx.rt.read_only_mode, loc);
    }

    {
        let c = ctx.clone();
        reg_pk_btn.connect_clicked(move |_| {
            if c.rt.read_only_mode {
                return;
            }
            let Some(card_a) = c.card_w.upgrade() else {
                return;
            };
            let c_in = c.clone();
            prompt_new_passkey_dialog(&card_a, loc, move |rp_id, user, alg, pw| {
                let c_done = c_in.clone();
                c_in.coord.spawn_scoped(
                    &c_in.rt,
                    async move {
                        tokio::task::spawn_blocking(move || -> Result<(), String> {
                            let vp = default_passkey_vault_path().map_err(|e| e.to_string())?;
                            let mut v = if vp.is_file() {
                                PasskeyVaultStore::open_with_passphrase(&vp, &pw)
                            } else {
                                PasskeyVaultStore::create_with_passphrase(
                                    &vp,
                                    &pw,
                                    MasterKeyBackend::Argon2idPassphrase,
                                    KdfParams::production(),
                                )
                            }
                            .map_err(|e| e.to_string())?;
                            let uid: [u8; 16] = random_bytes().map_err(|e| e.to_string())?;
                            authenticator_make_credential(
                                &mut v,
                                &MakeCredentialRequest {
                                    rp_id: rp_id.clone(),
                                    rp_name: rp_id,
                                    user_id: uid.to_vec(),
                                    user_name: user.clone(),
                                    user_display_name: user,
                                    client_data_hash: [0_u8; 32],
                                    algorithm: alg,
                                    exclude_credentials: vec![],
                                    require_uv: true,
                                    user_verified: true,
                                },
                            )
                            .map_err(|e| e.to_string())?;
                            v.save().map_err(|e| e.to_string())
                        })
                        .await
                        .unwrap_or_else(|e| Err(e.to_string()))
                    },
                    move |res| match res {
                        Ok(()) => {
                            (c_done.status_cb)(tr(loc, "已注册新通行密钥", "Passkey registered"));
                            invoke_refresh(&c_done.weak_refresh);
                        }
                        Err(e) => (c_done.status_cb)(&e),
                    },
                );
            });
        });
    }
    {
        let c = ctx.clone();
        exp_btn.connect_clicked(move |_| {
            if c.rt.read_only_mode {
                return;
            }
            let Some(card_e) = c.card_w.upgrade() else {
                return;
            };
            let c_in = c.clone();
            prompt_backup_dialog(
                &card_e,
                loc,
                false,
                default_backup_path(),
                move |dest, vp_pw, bk_pw| {
                    let c_done = c_in.clone();
                    c_in.coord.spawn_scoped(
                        &c_in.rt,
                        async move {
                            tokio::task::spawn_blocking(move || -> Result<(), String> {
                                let vp =
                                    default_passkey_vault_path().map_err(|e| e.to_string())?;
                                let v = PasskeyVaultStore::open_with_passphrase(&vp, &vp_pw)
                                    .map_err(|e| e.to_string())?;
                                let bytes = v
                                    .export_encrypted_backup(&bk_pw, KdfParams::production())
                                    .map_err(|e| e.to_string())?;
                                niridesk_sys::fs_safe::atomic_write_bytes_strict(
                                    &dest, &bytes, 0o600, true,
                                )
                                .map_err(|e| e.to_string())
                            })
                            .await
                            .unwrap_or_else(|e| Err(e.to_string()))
                        },
                        move |res| match res {
                            Ok(()) => (c_done.status_cb)(tr(
                                loc,
                                "已导出加密备份文件",
                                "Encrypted backup exported",
                            )),
                            Err(e) => (c_done.status_cb)(&e),
                        },
                    );
                },
            );
        });
    }
    {
        let c = ctx.clone();
        imp_btn.connect_clicked(move |_| {
            if c.rt.read_only_mode {
                return;
            }
            let Some(card_i) = c.card_w.upgrade() else {
                return;
            };
            let c_in = c.clone();
            prompt_backup_dialog(
                &card_i,
                loc,
                true,
                default_backup_path(),
                move |src, new_pw, bk_pw| {
                    let c_done = c_in.clone();
                    c_in.coord.spawn_scoped(
                        &c_in.rt,
                        async move {
                            tokio::task::spawn_blocking(move || -> Result<(), String> {
                                let raw = niridesk_sys::fs_safe::read_bytes_bounded_strict(
                                    &src,
                                    4 * 1024 * 1024,
                                    false,
                                )
                                .map_err(|e| e.to_string())?;
                                let (pub_idx, sec) =
                                    PasskeyVaultStore::import_encrypted_backup(&raw, &bk_pw)
                                        .map_err(|e| e.to_string())?;
                                let vp =
                                    default_passkey_vault_path().map_err(|e| e.to_string())?;
                                let mut v = PasskeyVaultStore::create_with_passphrase(
                                    &vp,
                                    &new_pw,
                                    MasterKeyBackend::Argon2idPassphrase,
                                    KdfParams::production(),
                                )
                                .map_err(|e| e.to_string())?;
                                v.public_index = pub_idx;
                                v.secrets = sec;
                                v.save().map_err(|e| e.to_string())
                            })
                            .await
                            .unwrap_or_else(|e| Err(e.to_string()))
                        },
                        move |res| match res {
                            Ok(()) => {
                                (c_done.status_cb)(tr(
                                    loc,
                                    "已校验并导入密钥备份",
                                    "Backup verified and imported",
                                ));
                                invoke_refresh(&c_done.weak_refresh);
                            }
                            Err(e) => (c_done.status_cb)(&e),
                        },
                    );
                },
            );
        });
    }

    adv_box.append(&reg_pk_btn);
    adv_box.append(&exp_btn);
    adv_box.append(&imp_btn);
    db.append(&build_disclosure(
        tr(loc, "高级操作与离线加密备份", "Advanced & Encrypted Backup"),
        Some("ndvault"),
        false,
        &adv_box,
    ));
}
