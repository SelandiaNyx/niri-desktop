//! Progressive-disclosure strip for registering passkeys and exporting/importing encrypted
//! `.ndvault` backups in `"pkg-passkey-vault"`.
//!
//! What this file owns:
//! - Building the collapsed `"ndvault"` disclosure row containing Register Passkey, Export Backup,
//!   and Import Backup actions.
//! - Bounding imported backup reads to [`BACKUP_IMPORT_MAX_BYTES`] with strict symlink-safe I/O.
//!
//! What this file does NOT own:
//! - Displaying saved passkeys (`passkeys.rs`) or SSH/SK keys (`ssh_keys.rs`).
//!
//! Cycle & safety invariants:
//! - Disables all three mutation triggers when `runtime.read_only_mode` is active.
//! - Captures `ctx.card_w` (`glib::WeakRef`) and `ctx.weak_refresh` (`WeakRefreshSlot`) to prevent
//!   strong cycles back to the card or refresh closure.
//! - Uses `niridesk_sys::fs_safe` strict atomic write (`0o600`) and bounded reads inside
//!   `tokio::task::spawn_blocking`.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_sys::passkey::{
    KdfParams, MakeCredentialRequest, MasterKeyBackend, PasskeyVaultStore,
    authenticator_make_credential, default_passkey_vault_path, random_bytes,
};

use super::super::super::dialogs::{prompt_backup_dialog, prompt_new_passkey_dialog};
use super::super::default_backup_path;
use super::{
    VaultActionCtx, disable_if_readonly, invoke_refresh, open_or_create_vault_with_passphrase,
};
use crate::domains::{build_disclosure, make_pill_button};

/// Maximum accepted size (4 MiB) when importing an encrypted `.ndvault` backup file.
const BACKUP_IMPORT_MAX_BYTES: usize = 4 * 1024 * 1024;

pub(in crate::domains::packages_security::passkey_vault::vault_card) fn append_advanced_backup_disclosure(db: &gtk4::Box, ctx: &VaultActionCtx) {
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
                            let mut v = open_or_create_vault_with_passphrase(&vp, &pw)?;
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
                                    BACKUP_IMPORT_MAX_BYTES,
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
