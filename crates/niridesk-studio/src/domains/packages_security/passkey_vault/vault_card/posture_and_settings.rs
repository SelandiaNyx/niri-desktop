//! Hardware posture 3-tile grid and SSH agent / unlock-latch settings for `"pkg-passkey-vault"`.
//!
//! What this file owns:
//! - Displaying keyring status, requested hardware checks and fingerprint enrollment counts.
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
    FingerprintStatus, KeyringStatus, PasskeySecurityStatus, default_passkey_config_path,
    save_passkey_config, write_ssh_agent_env_dropin_in,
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

/// A visible device or unlocked keyring does not prove which mechanism
/// protects a particular vault. Describe only observations we actually made.
pub(super) fn posture_text(
    status: Option<PasskeySecurityStatus>,
    loc: UiLocale,
) -> [(String, String); 3] {
    let unknown = tr(loc, "未知", "Unknown");
    let unchecked = tr(loc, "未查询", "Not checked");
    let keyring = match status.map(|s| s.keyring) {
        None => unchecked,
        Some(KeyringStatus::Stopped) => tr(loc, "未运行", "Stopped"),
        Some(KeyringStatus::Running) => tr(loc, "运行中", "Running"),
        Some(KeyringStatus::NoDefaultCollection) => tr(loc, "无默认集合", "No default collection"),
        Some(KeyringStatus::Unlocked) => tr(loc, "已解锁", "Unlocked"),
        Some(KeyringStatus::Locked) => tr(loc, "已锁定", "Locked"),
        Some(KeyringStatus::Unknown) => unknown,
    };
    let devices = status.and_then(|s| s.devices);
    let tpm = match devices {
        None => tr(loc, "硬件未检查", "Hardware not checked"),
        Some(info) if info.tpm2_accessible => tr(loc, "可信模块可访问", "TPM accessible"),
        Some(info) if info.tpm2_present => tr(loc, "可信模块受限", "TPM access restricted"),
        Some(_) => tr(loc, "未检测到可信模块", "No TPM detected"),
    };
    let keys = devices.and_then(|d| d.detected_keys).map_or_else(
        || {
            if devices.is_some() {
                unknown.to_owned()
            } else {
                unchecked.to_owned()
            }
        },
        |n| n.to_string(),
    );
    let hid = match devices {
        None => tr(loc, "按需检查", "Check on request"),
        Some(info) if info.uhid_accessible => tr(loc, "虚拟输入可用", "Virtual input available"),
        Some(_) => tr(loc, "虚拟输入不可用", "Virtual input unavailable"),
    };
    let (prints, note) = match status.map(|s| s.fingerprints) {
        None => (unchecked.to_owned(), tr(loc, "当前账户", "Current account")),
        Some(FingerprintStatus::Count(n)) => (
            n.to_string(),
            tr(loc, "默认设备已录入", "Enrolled on default reader"),
        ),
        Some(FingerprintStatus::NoReader) => {
            (tr(loc, "无默认设备", "No default reader").into(), unchecked)
        }
        Some(FingerprintStatus::Running) => {
            (unchecked.into(), tr(loc, "服务运行中", "Service running"))
        }
        Some(FingerprintStatus::Stopped) => {
            (unchecked.into(), tr(loc, "服务未运行", "Service stopped"))
        }
        Some(FingerprintStatus::Unknown) => {
            (unknown.into(), tr(loc, "未能核实", "Could not verify"))
        }
    };
    [
        (keyring.into(), tpm.into()),
        (keys, hid.into()),
        (prints, note.into()),
    ]
}

pub(super) fn append_posture_grid(db: &gtk4::Box, snap: &PasskeyUiSnapshot, loc: UiLocale) {
    let grid = build_tile_grid(3);
    let titles = [
        tr(loc, "密钥环", "Keyring"),
        tr(loc, "硬件安全密钥", "Security keys"),
        tr(loc, "指纹录入", "Fingerprints"),
    ];
    for (title, (value, description)) in titles.into_iter().zip(posture_text(snap.status, loc)) {
        append_tile_to_grid(&grid, &make_posture_tile(title, &value, &description), 150);
    }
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
