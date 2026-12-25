//! Saved WebAuthn passkeys list section for `"pkg-passkey-vault"`.
//!
//! What this file owns:
//! - Formatting passkey algorithm labels and list row subtitles.
//! - Rendering the saved passkeys group, empty state, and passphrase-gated revoke button.
//!
//! What this file does NOT own:
//! - Registering new passkeys or `.ndvault` backup flows (`backup_disclosure.rs`).
//! - SSH/SK key management (`ssh_keys.rs`).
//!
//! Cycle & safety invariants:
//! - Captures `ctx.card_w` (`glib::WeakRef`) and `ctx.weak_refresh` (`WeakRefreshSlot`) so row
//!   buttons cannot retain strong cycles back to the card or refresh closure.
//! - Runs vault decryption, revocation, and persistence inside `tokio::task::spawn_blocking`.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_sys::passkey::{PasskeyAlgorithm, PasskeyVaultStore, default_passkey_vault_path};

use super::super::super::dialogs::prompt_passphrase_dialog;
use super::super::PasskeyUiSnapshot;
use super::{VaultActionCtx, disable_if_readonly, invoke_refresh};
use crate::domains::{build_empty_state, build_list, build_list_row, make_pill_button};

pub(super) fn passkey_algorithm_label(alg: PasskeyAlgorithm) -> &'static str {
    match alg {
        PasskeyAlgorithm::Es256 => "ES256",
        PasskeyAlgorithm::Ed25519 => "Ed25519",
    }
}

pub(super) fn format_passkey_subtitle(
    user_name: &str,
    alg: PasskeyAlgorithm,
    sign_count: u32,
) -> String {
    format!(
        "{} · {} · #{}",
        user_name,
        passkey_algorithm_label(alg),
        sign_count
    )
}

pub(in crate::domains::packages_security::passkey_vault::vault_card) fn append_passkeys_section(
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
        let subtitle = format_passkey_subtitle(&rec.user_name, rec.algorithm, rec.sign_count);
        let row = build_list_row(
            Some("dialog-password-symbolic"),
            &rec.rp_id,
            Some(&subtitle),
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
