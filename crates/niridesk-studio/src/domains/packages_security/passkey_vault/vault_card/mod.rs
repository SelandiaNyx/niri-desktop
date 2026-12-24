//! Card `"pkg-passkey-vault"` body builder following frozen Spatial Glass v2 primitives.
//!
//! Decomposed into cohesive submodules under `passkey_vault/vault_card/`:
//! - `posture_and_settings`: hardware posture 3-tile grid, SSH agent drop-in toggle, and unlock
//!   latch window segmented control (honoring `read_only_mode`).
//! - `lists_and_backup`: saved passkeys, SSH/SK keys, and offline encrypted backup disclosure
//!   using `glib::WeakRef` card anchors & `WeakRefreshSlot` to break strong reference cycles.

mod lists_and_backup;
mod posture_and_settings;

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::{Rc, Weak};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::passkey::{
    PasskeyPublicIndex, PasskeySecurityStatus, PasskeyVaultConfig, PasskeyVaultStore,
    default_passkey_config_path, default_passkey_vault_path, is_ssh_agent_env_dropin_enabled_in,
    load_passkey_config, probe_passkey_security_status,
};

use lists_and_backup::{
    VaultActionCtx, append_advanced_backup_disclosure, append_passkeys_section,
    append_ssh_keys_section,
};
use posture_and_settings::{append_posture_grid, append_ssh_and_latch_settings};
use crate::domains::{DomainCoordinator, build_section_card, clear_box_children, make_pill_button};
use crate::runtime::StudioRuntime;

pub(super) type RefreshSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
pub(super) type WeakRefreshSlot = Weak<RefCell<Option<Rc<dyn Fn()>>>>;

#[derive(Clone, Default)]
pub(super) struct PasskeyUiSnapshot {
    pub(super) status: Option<PasskeySecurityStatus>,
    pub(super) public_index: PasskeyPublicIndex,
    pub(super) config: PasskeyVaultConfig,
    pub(super) ssh_dropin_active: bool,
}

pub(super) fn xdg_config_dir() -> PathBuf {
    niridesk_sys::fs_safe::resolve_xdg_dir_strict("XDG_CONFIG_HOME", ".config")
        .unwrap_or_else(|_| PathBuf::from(".config"))
}

pub(super) fn default_backup_path() -> PathBuf {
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

/// Build Domain 8 card `"pkg-passkey-vault"`.
pub(in crate::domains::packages_security) fn build_passkey_vault_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "通行密钥与 SSH 密钥保险箱", "Passkeys & SSH Key Vault"),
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
    // Weak slot breaks `render_fn <-> trigger_refresh_slot` strong cycle.
    let weak_refresh_slot: WeakRefreshSlot = Rc::downgrade(&trigger_refresh_slot);

    let render_fn: Rc<dyn Fn()> = {
        let db_w = dynamic_box.downgrade();
        let snap_r = Rc::clone(&snap_rc);
        let sup_r = Rc::clone(&suppress_sw);
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let status_c = Rc::clone(&set_status);
        let card_w = card.downgrade();
        Rc::new(move || {
            let Some(db) = db_w.upgrade() else {
                return;
            };
            clear_box_children(&db);
            let snap = snap_r.borrow().clone();

            append_posture_grid(&db, &snap, loc);
            append_ssh_and_latch_settings(&db, &snap, &sup_r, &rt_c, &coord_c, &status_c, loc);

            let act_ctx = VaultActionCtx {
                card_w: card_w.clone(),
                rt: rt_c.clone(),
                coord: coord_c.clone(),
                status_cb: Rc::clone(&status_c),
                weak_refresh: weak_refresh_slot.clone(),
                loc,
            };
            append_passkeys_section(&db, &snap, &act_ctx);
            append_ssh_keys_section(&db, &snap, &act_ctx);
            append_advanced_backup_disclosure(&db, &act_ctx);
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
