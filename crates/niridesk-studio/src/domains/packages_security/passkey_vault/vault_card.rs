//! Card `"pkg-passkey-vault"` body builder following frozen Spatial Glass v2 primitives.
//!
//! - **What this file owns**: Posture 3-tile grid, SSH agent drop-in & latch controls, saved
//!   passkeys list, SSH/SK key list with one-click clipboard copy, and backup/register disclosure.
//! - **Explicitly does NOT own**: Dialog widget construction (`dialogs.rs`) or cryptographic
//!   storage (`niridesk-sys::passkey`).
//! - **Copy & layout invariants**: Strict single-language copy (`tr(loc, zh, en)`), `.nd-user-content`
//!   for RP IDs/usernames/SSH comments/fingerprints, and `min_child_w = 150` keeping Domain 8 `<= 728px`.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::passkey::{
    KdfParams, MakeCredentialRequest, MasterKeyBackend, PasskeyPublicIndex, PasskeySecurityStatus,
    PasskeyVaultConfig, PasskeyVaultStore, authenticator_make_credential, create_ssh_key,
    default_passkey_config_path, default_passkey_vault_path, is_ssh_agent_env_dropin_enabled_in,
    load_passkey_config, probe_passkey_security_status, random_bytes, save_passkey_config,
    write_ssh_agent_env_dropin_in,
};

use super::dialogs::{
    prompt_backup_dialog, prompt_new_passkey_dialog, prompt_new_ssh_key_dialog,
    prompt_passphrase_dialog,
};
use crate::domains::{
    DomainCoordinator, append_tile_to_grid, build_disclosure, build_empty_state, build_list,
    build_list_row, build_section_card, build_segmented, build_tile_grid, clear_box_children,
    make_pill_button,
};
use crate::runtime::StudioRuntime;

type RefreshSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;

#[derive(Clone, Default)]
struct PasskeyUiSnapshot {
    status: Option<PasskeySecurityStatus>,
    public_index: PasskeyPublicIndex,
    config: PasskeyVaultConfig,
    ssh_dropin_active: bool,
}

fn xdg_config_dir() -> PathBuf {
    niridesk_sys::fs_safe::resolve_xdg_dir_strict("XDG_CONFIG_HOME", ".config")
        .unwrap_or_else(|_| PathBuf::from(".config"))
}

fn default_backup_path() -> PathBuf {
    niridesk_sys::fs_safe::resolve_home_dir_trusted()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join("niridesk-passkeys-backup.ndvault")
}

fn load_snapshot_blocking() -> PasskeyUiSnapshot {
    let cfg_path = default_passkey_config_path().ok();
    let config = cfg_path
        .as_deref()
        .map(load_passkey_config)
        .unwrap_or_default();
    let vault_path = default_passkey_vault_path().ok();
    let public_index = vault_path
        .as_deref()
        .and_then(|p| PasskeyVaultStore::read_public_index(p).ok())
        .unwrap_or_default();
    let ssh_dropin_active = is_ssh_agent_env_dropin_enabled_in(&xdg_config_dir());
    PasskeyUiSnapshot {
        status: None,
        public_index,
        config,
        ssh_dropin_active,
    }
}

fn make_posture_tile(title: &str, value: &str, hint: &str) -> gtk4::Box {
    let tile = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    tile.add_css_class("nd-tile");
    let t = gtk4::Label::new(Some(title));
    t.add_css_class("nd-caption");
    t.set_xalign(0.0);
    let v = gtk4::Label::new(Some(value));
    v.add_css_class("nd-row-title");
    v.set_xalign(0.0);
    v.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    let h = gtk4::Label::new(Some(hint));
    h.add_css_class("nd-dim-label");
    h.set_xalign(0.0);
    h.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    tile.append(&t);
    tile.append(&v);
    tile.append(&h);
    tile
}

fn backend_display_label(backend: MasterKeyBackend, loc: UiLocale) -> &'static str {
    match backend {
        MasterKeyBackend::Tpm2 => "TPM2",
        MasterKeyBackend::SecretService => "Secret Service",
        MasterKeyBackend::Argon2idPassphrase => tr(loc, "Argon2id 口令", "Argon2id Passphrase"),
    }
}

/// Build Domain 8 card `"pkg-passkey-vault"`.
pub(in crate::domains::packages_security) fn build_passkey_vault_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "通行密钥与 SSH 密钥保险箱",
            "Passkeys & SSH Key Vault",
        ),
        Some(tr(
            loc,
            "纯原生加密管理本机 WebAuthn 通行密钥与 OpenSSH 安全密钥，零读取浏览器私有登录状态或本地会话缓存。",
            "Manage native WebAuthn passkeys and OpenSSH keys in an encrypted local vault without touching browser cookies.",
        )),
    );

    let refresh_btn = make_pill_button(tr(loc, "刷新", "Refresh"), false);
    actions.append(&refresh_btn);

    let status_lbl = gtk4::Label::new(None);
    status_lbl.add_css_class("nd-caption");
    status_lbl.set_xalign(0.0);
    status_lbl.set_wrap(true);
    status_lbl.set_visible(false);

    let dynamic_box = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    body.append(&dynamic_box);
    body.append(&status_lbl);

    let snap_rc = Rc::new(RefCell::new(PasskeyUiSnapshot::default()));
    let suppress_sw = Rc::new(Cell::new(false));

    let set_status: Rc<dyn Fn(&str)> = {
        let lbl_w = status_lbl.downgrade();
        Rc::new(move |msg: &str| {
            if let Some(l) = lbl_w.upgrade() {
                l.set_text(msg);
                l.set_visible(!msg.is_empty());
            }
        })
    };

    let trigger_refresh_slot: RefreshSlot = Rc::new(RefCell::new(None));

    let render_fn: Rc<dyn Fn()> = {
        let db_w = dynamic_box.downgrade();
        let snap_r = Rc::clone(&snap_rc);
        let sup_r = Rc::clone(&suppress_sw);
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let status_c = Rc::clone(&set_status);
        let refresh_slot = Rc::clone(&trigger_refresh_slot);
        let card_w = card.downgrade();
        Rc::new(move || {
            let (Some(db), Some(card_anchor)) = (db_w.upgrade(), card_w.upgrade()) else {
                return;
            };
            clear_box_children(&db);
            let snap = snap_r.borrow().clone();

            // 1. 3-tile Hardware Posture Grid
            let grid = build_tile_grid(3);
            let (bk_val, bk_hint) = match snap.status.as_ref() {
                Some(st) => (
                    backend_display_label(st.active_backend, loc).to_string(),
                    if st.tpm2_present {
                        tr(loc, "TPM2 已探测", "TPM2 detected")
                    } else {
                        tr(loc, "纯软件加密", "Software AEAD")
                    }
                    .to_string(),
                ),
                None => (tr(loc, "探测中", "Probing").into(), tr(loc, "只读安全检查", "Read-only check").into()),
            };
            let (hid_val, hid_hint) = match snap.status.as_ref() {
                Some(st) => (
                    format!("{}", st.fido_hid_devices.len()),
                    if st.uhid_accessible {
                        tr(loc, "uhid 可用", "uhid ready")
                    } else {
                        tr(loc, "只读探测", "Read-only")
                    }
                    .to_string(),
                ),
                None => ("—".into(), tr(loc, "USB FIDO2 设备", "USB FIDO2 keys").into()),
            };
            let (bio_val, bio_hint): (String, String) = match snap.status.as_ref() {
                Some(st) if st.fprintd_enrolled_count > 0 => (
                    format!("{}", st.fprintd_enrolled_count),
                    tr(loc, "已录入指纹", "Enrolled prints").to_string(),
                ),
                Some(_) => (
                    tr(loc, "口令验证", "Passphrase").to_string(),
                    tr(loc, "无指纹设备回退", "No fprintd scanner").to_string(),
                ),
                None => ("—".to_string(), tr(loc, "生物识别状态", "Biometrics").to_string()),
            };
            append_tile_to_grid(
                &grid,
                &make_posture_tile(tr(loc, "保护后端", "Protection"), &bk_val, &bk_hint),
                150,
            );
            append_tile_to_grid(
                &grid,
                &make_posture_tile(tr(loc, "FIDO2 硬件密钥", "FIDO2 Keys"), &hid_val, &hid_hint),
                150,
            );
            append_tile_to_grid(
                &grid,
                &make_posture_tile(tr(loc, "用户验证", "Verification"), &bio_val, &bio_hint),
                150,
            );
            db.append(&grid);

            // 2. SSH Agent drop-in & latch settings
            let settings_list = build_list();
            let ssh_row = build_list_row(
                Some("utilities-terminal-symbolic"),
                tr(loc, "启用内置 SSH 密钥代理", "Enable Built-in SSH Agent"),
                Some(tr(
                    loc,
                    "管理隔离配置 SSH_AUTH_SOCK 环境变量",
                    "Manages isolated environment.d SSH_AUTH_SOCK drop-in",
                )),
                false,
            );
            let sw = gtk4::Switch::builder()
                .active(snap.ssh_dropin_active)
                .valign(gtk4::Align::Center)
                .build();
            {
                let sup_c = Rc::clone(&sup_r);
                let rt_s = rt_c.clone();
                let coord_s = coord_c.clone();
                let st_s = Rc::clone(&status_c);
                let cfg_cur = snap.config.clone();
                sw.connect_state_set(move |_, active| {
                    if sup_c.get() {
                        return glib::Propagation::Proceed;
                    }
                    let mut next_cfg = cfg_cur.clone();
                    next_cfg.ssh_agent_enabled = active;
                    let st_done = Rc::clone(&st_s);
                    coord_s.spawn_scoped(
                        &rt_s,
                        async move {
                            tokio::task::spawn_blocking(move || -> Result<(), String> {
                                write_ssh_agent_env_dropin_in(&xdg_config_dir(), active)
                                    .map_err(|e| e.to_string())?;
                                let cfg_p = default_passkey_config_path()
                                    .map_err(|e| e.to_string())?;
                                save_passkey_config(&cfg_p, &next_cfg)
                                    .map_err(|e| e.to_string())
                            })
                            .await
                            .unwrap_or_else(|e| Err(e.to_string()))
                        },
                        move |res| match res {
                            Ok(()) => st_done(tr(
                                loc,
                                "已更新 SSH 密钥代理配置",
                                "Updated SSH agent configuration",
                            )),
                            Err(e) => st_done(&e),
                        },
                    );
                    glib::Propagation::Proceed
                });
            }
            ssh_row.trailing.append(&sw);
            settings_list.append(&ssh_row.root);

            let latch_row = build_list_row(
                Some("preferences-system-time-symbolic"),
                tr(loc, "解锁免重复验证窗口", "Unlock Latch Window"),
                Some(tr(
                    loc,
                    "短时缓存验证状态，避免连续签名重复输入",
                    "Briefly cache verification across consecutive signs",
                )),
                false,
            );
            let latch_cur = match snap.config.unlock_latch_secs {
                0 => 0_u64,
                1..=120 => 60,
                _ => 300,
            };
            let rt_l = rt_c.clone();
            let coord_l = coord_c.clone();
            let cfg_l = snap.config.clone();
            let st_l = Rc::clone(&status_c);
            let latch_seg = build_segmented(
                &[
                    (0_u64, tr(loc, "每次", "Always"), None),
                    (60, "60s", None),
                    (300, "300s", None),
                ],
                latch_cur,
                move |secs| {
                    let mut next = cfg_l.clone();
                    next.unlock_latch_secs = secs;
                    let st_done = Rc::clone(&st_l);
                    coord_l.spawn_scoped(
                        &rt_l,
                        async move {
                            tokio::task::spawn_blocking(move || -> Result<(), String> {
                                let p = default_passkey_config_path().map_err(|e| e.to_string())?;
                                save_passkey_config(&p, &next).map_err(|e| e.to_string())
                            })
                            .await
                            .unwrap_or_else(|e| Err(e.to_string()))
                        },
                        move |res| {
                            if let Err(e) = res {
                                st_done(&e);
                            }
                        },
                    );
                },
            );
            latch_row.trailing.append(&latch_seg.container);
            settings_list.append(&latch_row.root);
            db.append(&settings_list);

            // 3. Saved Passkeys List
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
            } else {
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
                    let cid = rec.credential_id_b64.clone();
                    let rt_r = rt_c.clone();
                    let coord_r = coord_c.clone();
                    let st_r = Rc::clone(&status_c);
                    let ref_slot = Rc::clone(&refresh_slot);
                    let card_r = card_anchor.clone();
                    rev_btn.connect_clicked(move |_| {
                        let cid_c = cid.clone();
                        let rt_in = rt_r.clone();
                        let coord_in = coord_r.clone();
                        let st_in = Rc::clone(&st_r);
                        let ref_in = Rc::clone(&ref_slot);
                        prompt_passphrase_dialog(
                            &card_r,
                            loc,
                            tr(loc, "吊销通行密钥", "Revoke Passkey"),
                            tr(loc, "请输入金库口令以安全删除该凭据", "Enter vault passphrase to revoke this credential"),
                            tr(loc, "确认吊销", "Revoke"),
                            move |pw| {
                                coord_in.spawn_scoped(
                                    &rt_in,
                                    async move {
                                        tokio::task::spawn_blocking(move || -> Result<(), String> {
                                            let vp = default_passkey_vault_path().map_err(|e| e.to_string())?;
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
                                            st_in(tr(loc, "已吊销通行密钥", "Passkey revoked"));
                                            if let Some(f) = ref_in.borrow().as_ref() {
                                                f();
                                            }
                                        }
                                        Err(e) => st_in(&e),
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

            // 4. SSH & SK Keys List
            let ssh_hdr_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            let ssh_hdr = gtk4::Label::new(Some(tr(loc, "SSH 与 FIDO2 密钥", "SSH & SK Keys")));
            ssh_hdr.add_css_class("nd-group-label");
            ssh_hdr.set_xalign(0.0);
            ssh_hdr.set_hexpand(true);
            let add_ssh_btn = make_pill_button(tr(loc, "新建 SSH 密钥", "New SSH Key"), true);
            {
                let card_s = card_anchor.clone();
                let rt_s = rt_c.clone();
                let coord_s = coord_c.clone();
                let st_s = Rc::clone(&status_c);
                let ref_s = Rc::clone(&refresh_slot);
                add_ssh_btn.connect_clicked(move |_| {
                    let rt_in = rt_s.clone();
                    let coord_in = coord_s.clone();
                    let st_in = Rc::clone(&st_s);
                    let ref_in = Rc::clone(&ref_s);
                    prompt_new_ssh_key_dialog(&card_s, loc, move |comment, alg, pw| {
                        coord_in.spawn_scoped(
                            &rt_in,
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
                                    st_in(tr(loc, "已生成并加密保存 SSH 密钥", "Created and saved SSH key"));
                                    if let Some(f) = ref_in.borrow().as_ref() {
                                        f();
                                    }
                                }
                                Err(e) => st_in(&e),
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
            } else {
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
                    let st_cp = Rc::clone(&status_c);
                    copy_btn.connect_clicked(move |_| {
                        if let Some(disp) = gdk4::Display::default() {
                            disp.clipboard().set_text(&pub_line);
                            st_cp(tr(loc, "已复制 SSH 公钥到剪贴板", "Copied SSH public key"));
                        }
                    });
                    let del_btn = make_pill_button(tr(loc, "删除", "Delete"), false);
                    let kid = rec.key_id.clone();
                    let rt_d = rt_c.clone();
                    let coord_d = coord_c.clone();
                    let st_d = Rc::clone(&status_c);
                    let ref_d = Rc::clone(&refresh_slot);
                    let card_d = card_anchor.clone();
                    del_btn.connect_clicked(move |_| {
                        let kid_c = kid.clone();
                        let rt_in = rt_d.clone();
                        let coord_in = coord_d.clone();
                        let st_in = Rc::clone(&st_d);
                        let ref_in = Rc::clone(&ref_d);
                        prompt_passphrase_dialog(
                            &card_d,
                            loc,
                            tr(loc, "删除 SSH 密钥", "Delete SSH Key"),
                            tr(loc, "请输入金库口令以删除该密钥", "Enter vault passphrase to delete this key"),
                            tr(loc, "确认删除", "Delete"),
                            move |pw| {
                                coord_in.spawn_scoped(
                                    &rt_in,
                                    async move {
                                        tokio::task::spawn_blocking(move || -> Result<(), String> {
                                            let vp = default_passkey_vault_path().map_err(|e| e.to_string())?;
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
                                            st_in(tr(loc, "已删除 SSH 密钥", "SSH key deleted"));
                                            if let Some(f) = ref_in.borrow().as_ref() {
                                                f();
                                            }
                                        }
                                        Err(e) => st_in(&e),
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

            // 5. Progressive Disclosure: Register Local Passkey & Offline Encrypted Backup
            let adv_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            adv_box.set_margin_top(6);
            let reg_pk_btn = make_pill_button(tr(loc, "注册通行密钥", "Register Passkey"), false);
            let exp_btn = make_pill_button(tr(loc, "导出备份", "Export Backup"), false);
            let imp_btn = make_pill_button(tr(loc, "导入备份", "Import Backup"), false);
            {
                let c_a = card_anchor.clone();
                let rt_a = rt_c.clone();
                let co_a = coord_c.clone();
                let st_a = Rc::clone(&status_c);
                let rf_a = Rc::clone(&refresh_slot);
                reg_pk_btn.connect_clicked(move |_| {
                    let rt_in = rt_a.clone();
                    let co_in = co_a.clone();
                    let st_in = Rc::clone(&st_a);
                    let rf_in = Rc::clone(&rf_a);
                    prompt_new_passkey_dialog(&c_a, loc, move |rp_id, user, alg, pw| {
                        co_in.spawn_scoped(
                            &rt_in,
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
                                    st_in(tr(loc, "已注册新通行密钥", "Passkey registered"));
                                    if let Some(f) = rf_in.borrow().as_ref() {
                                        f();
                                    }
                                }
                                Err(e) => st_in(&e),
                            },
                        );
                    });
                });
            }
            {
                let c_e = card_anchor.clone();
                let rt_e = rt_c.clone();
                let co_e = coord_c.clone();
                let st_e = Rc::clone(&status_c);
                exp_btn.connect_clicked(move |_| {
                    let rt_in = rt_e.clone();
                    let co_in = co_e.clone();
                    let st_in = Rc::clone(&st_e);
                    prompt_backup_dialog(&c_e, loc, false, default_backup_path(), move |dest, vp_pw, bk_pw| {
                        co_in.spawn_scoped(
                            &rt_in,
                            async move {
                                tokio::task::spawn_blocking(move || -> Result<(), String> {
                                    let vp = default_passkey_vault_path().map_err(|e| e.to_string())?;
                                    let v = PasskeyVaultStore::open_with_passphrase(&vp, &vp_pw)
                                        .map_err(|e| e.to_string())?;
                                    let bytes = v
                                        .export_encrypted_backup(&bk_pw, KdfParams::production())
                                        .map_err(|e| e.to_string())?;
                                    niridesk_sys::fs_safe::atomic_write_bytes_strict(&dest, &bytes, 0o600, true)
                                        .map_err(|e| e.to_string())
                                })
                                .await
                                .unwrap_or_else(|e| Err(e.to_string()))
                            },
                            move |res| match res {
                                Ok(()) => st_in(tr(loc, "已导出加密备份文件", "Encrypted backup exported")),
                                Err(e) => st_in(&e),
                            },
                        );
                    });
                });
            }
            {
                let c_i = card_anchor.clone();
                let rt_i = rt_c.clone();
                let co_i = coord_c.clone();
                let st_i = Rc::clone(&status_c);
                let rf_i = Rc::clone(&refresh_slot);
                imp_btn.connect_clicked(move |_| {
                    let rt_in = rt_i.clone();
                    let co_in = co_i.clone();
                    let st_in = Rc::clone(&st_i);
                    let rf_in = Rc::clone(&rf_i);
                    prompt_backup_dialog(&c_i, loc, true, default_backup_path(), move |src, new_pw, bk_pw| {
                        co_in.spawn_scoped(
                            &rt_in,
                            async move {
                                tokio::task::spawn_blocking(move || -> Result<(), String> {
                                    let raw = niridesk_sys::fs_safe::read_bytes_bounded_strict(
                                        &src,
                                        4 * 1024 * 1024,
                                        false,
                                    )
                                    .map_err(|e| e.to_string())?;
                                    let (pub_idx, sec) = PasskeyVaultStore::import_encrypted_backup(&raw, &bk_pw)
                                        .map_err(|e| e.to_string())?;
                                    let vp = default_passkey_vault_path().map_err(|e| e.to_string())?;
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
                                    st_in(tr(loc, "已校验并导入密钥备份", "Backup verified and imported"));
                                    if let Some(f) = rf_in.borrow().as_ref() {
                                        f();
                                    }
                                }
                                Err(e) => st_in(&e),
                            },
                        );
                    });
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
        })
    };

    let trigger_refresh: Rc<dyn Fn()> = {
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let snap_r = Rc::clone(&snap_rc);
        let sup_r = Rc::clone(&suppress_sw);
        let render_c = Rc::clone(&render_fn);
        Rc::new(move || {
            let snap_in = Rc::clone(&snap_r);
            let sup_in = Rc::clone(&sup_r);
            let render_in = Rc::clone(&render_c);
            coord_c.spawn_scoped(
                &rt_c,
                async move {
                    let (mut snap, status) = tokio::join!(
                        async {
                            tokio::task::spawn_blocking(load_snapshot_blocking)
                                .await
                                .unwrap_or_default()
                        },
                        probe_passkey_security_status(),
                    );
                    snap.status = Some(status);
                    snap
                },
                move |snap| {
                    *snap_in.borrow_mut() = snap;
                    sup_in.set(true);
                    render_in();
                    sup_in.set(false);
                },
            );
        })
    };
    *trigger_refresh_slot.borrow_mut() = Some(Rc::clone(&trigger_refresh));
    {
        let slot_clear = Rc::clone(&trigger_refresh_slot);
        card.connect_destroy(move |_| {
            slot_clear.borrow_mut().take();
        });
    }
    {
        let rf = Rc::clone(&trigger_refresh);
        refresh_btn.connect_clicked(move |_| rf());
    }

    render_fn();
    trigger_refresh();
    card
}
