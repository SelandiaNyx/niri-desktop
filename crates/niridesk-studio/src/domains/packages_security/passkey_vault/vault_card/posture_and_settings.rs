//! Hardware posture 3-tile grid and SSH agent / unlock-latch settings for `"pkg-passkey-vault"`.
//!
//! What this file owns:
//! - Displaying TPM2/AEAD backend, FIDO2 HID device count, and `fprintd` biometric posture tiles.
//! - Rendering SSH agent `environment.d` drop-in switch and unlock latch segmented control,
//!   honoring `runtime.read_only_mode`.
//!
//! What this file does NOT own: passkey/SSH key lists or backup dialogs (`lists_and_backup.rs`).

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::passkey::{
    MasterKeyBackend, default_passkey_config_path, save_passkey_config,
    write_ssh_agent_env_dropin_in,
};

use super::{PasskeyUiSnapshot, xdg_config_dir};
use crate::domains::{
    DomainCoordinator, append_tile_to_grid, build_list, build_list_row, build_segmented,
    build_tile_grid,
};
use crate::runtime::StudioRuntime;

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

pub(super) fn append_posture_grid(db: &gtk4::Box, snap: &PasskeyUiSnapshot, loc: UiLocale) {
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
        None => (
            tr(loc, "探测中", "Probing").into(),
            tr(loc, "只读安全检查", "Read-only check").into(),
        ),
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
        None => (
            "—".into(),
            tr(loc, "USB FIDO2 设备", "USB FIDO2 keys").into(),
        ),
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
        None => (
            "—".to_string(),
            tr(loc, "生物识别状态", "Biometrics").to_string(),
        ),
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
}

pub(super) fn append_ssh_and_latch_settings(
    db: &gtk4::Box,
    snap: &PasskeyUiSnapshot,
    sup_r: &Rc<Cell<bool>>,
    rt_c: &StudioRuntime,
    coord_c: &DomainCoordinator,
    status_c: &Rc<dyn Fn(&str)>,
    loc: UiLocale,
) {
    let settings_list = build_list();
    let ro = rt_c.read_only_mode;
    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");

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
    if ro {
        sw.set_sensitive(false);
        sw.set_tooltip_text(Some(ro_tip));
    } else {
        let sup_c = Rc::clone(sup_r);
        let rt_s = rt_c.clone();
        let coord_s = coord_c.clone();
        let st_s = Rc::clone(status_c);
        let cfg_cur = snap.config.clone();
        sw.connect_state_set(move |_, active| {
            if sup_c.get() || rt_s.read_only_mode {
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
                        let cfg_p = default_passkey_config_path().map_err(|e| e.to_string())?;
                        save_passkey_config(&cfg_p, &next_cfg).map_err(|e| e.to_string())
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
    let st_l = Rc::clone(status_c);
    let latch_seg = build_segmented(
        &[
            (0_u64, tr(loc, "每次", "Always"), None),
            (60, "60s", None),
            (300, "300s", None),
        ],
        latch_cur,
        move |secs| {
            if rt_l.read_only_mode {
                return;
            }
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
    if ro {
        latch_seg.container.set_sensitive(false);
        latch_seg.container.set_tooltip_text(Some(ro_tip));
    }
    latch_row.trailing.append(&latch_seg.container);
    settings_list.append(&latch_row.root);
    db.append(&settings_list);
}
