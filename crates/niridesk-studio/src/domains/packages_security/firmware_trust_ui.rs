//! Card `"pkg-firmware-trust"` — `fwupd` LVFS firmware health and Thunderbolt/USB trust audit.
//!
//! - **What this file owns**:
//!   - 2-column posture tile grid summarizing `fwupd` availability, pending updates, and bus devices.
//!   - Optional Polkit `fwupdmgr refresh --force` action button.
//!   - Firmware device inventory `.nd-list` and collapsible Thunderbolt/USB trust list.
//! - **Explicitly does NOT own**: PCIe/IOMMU topology (`device_tree_ui.rs`) or USB wakeup rules
//!   (`wakeup_sources_ui.rs`).
//! - **Degradation invariants**: Missing `fwupd` or Thunderbolt sysfs entries render clean empty
//!   states with zero errors; full Thunderbolt UUIDs are already redacted to `…xxxx` by `niridesk-sys`.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::os_convergence::{
    BusTrustDevice, FwupdStatus, probe_fwupd_status, refresh_fwupd_metadata_via_polkit,
    scan_bus_trust_devices,
};

use super::shared::sanitize_single_line;
use crate::domains::{
    BadgeKind, DomainCoordinator, append_tile_to_grid, build_disclosure, build_empty_state,
    build_list, build_list_row, build_section_card, build_tile_grid, clear_box_children,
    confirm_action, make_pill_button, set_badge_state,
};
use crate::runtime::StudioRuntime;

#[derive(Clone, Default)]
struct FirmwareTrustSnapshot {
    fwupd: FwupdStatus,
    bus_devices: Vec<BusTrustDevice>,
}

fn make_stat_tile(title: &str, value: &str) -> (gtk4::Box, gtk4::Label) {
    let tile = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    tile.add_css_class("nd-tile");
    let t = gtk4::Label::new(Some(title));
    t.add_css_class("nd-caption");
    t.set_xalign(0.0);
    t.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    let v = gtk4::Label::new(Some(value));
    v.add_css_class("nd-row-title");
    v.set_xalign(0.0);
    v.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    tile.append(&t);
    tile.append(&v);
    (tile, v)
}

/// Build Domain 8 card `"pkg-firmware-trust"`.
pub(in crate::domains::packages_security) fn build_firmware_trust_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "固件健康与外设信任状态", "Firmware Health & Bus Trust"),
        Some(tr(
            loc,
            "查询 fwupd 与 LVFS 固件更新状态，并审阅 Thunderbolt 与 USB 外设授权情况。",
            "Inspect fwupd/LVFS firmware health and review Thunderbolt & USB device authorization.",
        )),
    );

    let refresh_btn = make_pill_button(tr(loc, "刷新", "Refresh"), false);
    let lvfs_btn = make_pill_button(tr(loc, "更新 LVFS 元数据", "Refresh LVFS"), false);
    lvfs_btn.set_sensitive(!runtime.read_only_mode);
    actions.append(&refresh_btn);
    actions.append(&lvfs_btn);

    let grid = build_tile_grid(2);
    let (fw_tile, fw_val) = make_stat_tile(
        tr(loc, "fwupd 固件状态", "fwupd Status"),
        tr(loc, "检测中…", "Probing…"),
    );
    let (bus_tile, bus_val) = make_stat_tile(
        tr(loc, "外设授权统计", "Bus Devices"),
        "—",
    );
    append_tile_to_grid(&grid, &fw_tile, 150);
    append_tile_to_grid(&grid, &bus_tile, 150);

    let fw_list = build_list();
    let bus_list = build_list();
    let bus_disc = build_disclosure(
        tr(
            loc,
            "Thunderbolt 与 USB 信任状态",
            "Thunderbolt & USB Authorization",
        ),
        None,
        false,
        &bus_list,
    );

    body.append(&grid);
    body.append(&fw_list);
    body.append(&bus_disc);

    let trigger: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let cd = coord.clone();
        let fw_v_w = fw_val.downgrade();
        let bus_v_w = bus_val.downgrade();
        let fwl_w = fw_list.downgrade();
        let busl_w = bus_list.downgrade();
        Rc::new(move || {
            let fw_vd_w = fw_v_w.clone();
            let bus_vd_w = bus_v_w.clone();
            let fwl_d_w = fwl_w.clone();
            let busl_d_w = busl_w.clone();
            cd.spawn_scoped(
                &rt,
                async move {
                    let (fwupd, bus_res) = tokio::join!(
                        probe_fwupd_status(),
                        tokio::task::spawn_blocking(scan_bus_trust_devices),
                    );
                    FirmwareTrustSnapshot {
                        fwupd,
                        bus_devices: bus_res.unwrap_or_default(),
                    }
                },
                move |snap| {
                    let (Some(fw_vd), Some(bus_vd), Some(fwl_d), Some(busl_d)) = (
                        fw_vd_w.upgrade(),
                        bus_vd_w.upgrade(),
                        fwl_d_w.upgrade(),
                        busl_d_w.upgrade(),
                    ) else {
                        return;
                    };
                    clear_box_children(&fwl_d);
                    clear_box_children(&busl_d);

                    if !snap.fwupd.daemon_available {
                        fw_vd.set_text(tr(loc, "服务未运行", "Unavailable"));
                        fwl_d.append(&build_empty_state(
                            "computer-symbolic",
                            tr(loc, "未检测到 fwupd 固件服务", "fwupd daemon unavailable"),
                            tr(
                                loc,
                                "安装并启动 fwupd 后可在此查看 LVFS 固件设备与待更新版本。",
                                "Install and enable fwupd to inspect LVFS firmware devices and updates.",
                            ),
                        ));
                    } else {
                        fw_vd.set_text(&match loc {
                            UiLocale::ZhCn => {
                                format!("{} 台设备 · {} 项待更新", snap.fwupd.devices.len(), snap.fwupd.updates_count)
                            }
                            UiLocale::EnUs => {
                                format!("{} devices · {} updates", snap.fwupd.devices.len(), snap.fwupd.updates_count)
                            }
                        });
                        if snap.fwupd.devices.is_empty() {
                            fwl_d.append(&build_empty_state(
                                "computer-symbolic",
                                tr(loc, "暂无报告的固件设备", "No firmware devices reported"),
                                tr(loc, "当前固件服务未返回可升级硬件。", "The daemon returned no updatable hardware."),
                            ));
                        } else {
                            for dev in snap.fwupd.devices.iter().take(20) {
                                let sub = if dev.vendor.is_empty() {
                                    dev.version.clone()
                                } else {
                                    format!("{} · {}", dev.vendor, dev.version)
                                };
                                let row = build_list_row(
                                    Some("computer-symbolic"),
                                    &dev.name,
                                    Some(&sub),
                                    false,
                                );
                                row.title.add_css_class("nd-user-content");
                                if let Some(sub) = &row.subtitle {
                                    sub.add_css_class("nd-user-content");
                                }
                                let badge = gtk4::Label::new(None);
                                badge.add_css_class("nd-badge");
                                if let Some(upd) = &dev.update_version {
                                    set_badge_state(&badge, BadgeKind::Warn, upd);
                                    badge.add_css_class("nd-user-content");
                                } else {
                                    set_badge_state(&badge, BadgeKind::Ok, tr(loc, "已是最新", "Up to date"));
                                }
                                row.trailing.append(&badge);
                                fwl_d.append(&row.root);
                            }
                        }
                    }

                    let auth_count = snap.bus_devices.iter().filter(|d| d.authorized).count();
                    bus_vd.set_text(&match loc {
                        UiLocale::ZhCn => format!("{}/{} 已授权", auth_count, snap.bus_devices.len()),
                        UiLocale::EnUs => format!("{}/{} authorized", auth_count, snap.bus_devices.len()),
                    });

                    if snap.bus_devices.is_empty() {
                        busl_d.append(&build_empty_state(
                            "drive-removable-media-usb-symbolic",
                            tr(loc, "未检测到外置总线设备", "No Thunderbolt or USB devices detected"),
                            tr(loc, "接入设备后刷新即可审阅授权状态。", "Connect a device and refresh to inspect trust state."),
                        ));
                    } else {
                        for dev in snap.bus_devices.iter().take(24) {
                            let sub = if dev.vendor.is_empty() {
                                format!("{} · {}", dev.bus, dev.id_tag)
                            } else {
                                format!("{} · {} · {}", dev.bus, dev.vendor, dev.id_tag)
                            };
                            let row = build_list_row(
                                Some("drive-removable-media-usb-symbolic"),
                                &dev.name,
                                Some(&sub),
                                false,
                            );
                            row.title.add_css_class("nd-user-content");
                            if let Some(sub) = &row.subtitle {
                                sub.add_css_class("nd-user-content");
                            }
                            let badge = gtk4::Label::new(None);
                            badge.add_css_class("nd-badge");
                            if dev.authorized {
                                set_badge_state(&badge, BadgeKind::Ok, tr(loc, "已授权", "Authorized"));
                            } else {
                                set_badge_state(&badge, BadgeKind::Warn, tr(loc, "未授权", "Untrusted"));
                            }
                            row.trailing.append(&badge);
                            busl_d.append(&row.root);
                        }
                    }
                },
            );
        })
    };

    {
        let rf = Rc::clone(&trigger);
        refresh_btn.connect_clicked(move |_| rf());
    }
    {
        let rt = runtime.clone();
        let cd = coord.clone();
        let rf = Rc::clone(&trigger);
        lvfs_btn.connect_clicked(move |btn| {
            let rt_c = rt.clone();
            let cd_c = cd.clone();
            let rf_c = Rc::clone(&rf);
            confirm_action(
                Some(btn),
                tr(loc, "刷新 LVFS 固件元数据", "Refresh LVFS Metadata"),
                tr(
                    loc,
                    "将通过 Polkit 调用 fwupdmgr 拉取最新固件元数据缓存。",
                    "Invoke fwupdmgr refresh --force via Polkit to update firmware metadata.",
                ),
                tr(loc, "刷新元数据", "Refresh"),
                move || {
                    let cd_end = cd_c.clone();
                    let rf_end = Rc::clone(&rf_c);
                    cd_c.spawn_scoped(
                        &rt_c,
                        async move {
                            tokio::task::spawn_blocking(refresh_fwupd_metadata_via_polkit).await
                        },
                        move |res| match res {
                            Ok(Ok(())) => {
                                cd_end.toast(tr(loc, "LVFS 固件元数据已更新。", "LVFS metadata refreshed."));
                                rf_end();
                            }
                            Ok(Err(e)) => cd_end.toast(&sanitize_single_line(&e.to_string(), 160)),
                            Err(e) => cd_end.toast(&sanitize_single_line(&e.to_string(), 160)),
                        },
                    );
                },
            );
        });
    }

    trigger();
    card
}
