//! Attaches the 3 actionable attention strips to Home Card 1 (`ov_body`):
//! 1. 7-layer health & one-click auto-fix banner (`"home-autofix"`).
//! 2. Bounded read-only `.pacnew`/`.pacsave` attention banner (hidden when 0 pending).
//! 3. Wireless battery readiness strip (hidden when no udev/BlueZ action is needed).
//!
//! - **Owns**: `attach_autofix_strips`.
//! - **Does NOT own**: Pure audit classifiers (`classify_and_links.rs`) or health fix execution
//!   (`health_render.rs`).
//! - **Fault-isolation & safety boundaries**: Uses generation counters for `.pacnew` scans,
//!   clears `wireless_refresh_slot` on destroy to break `Rc` cycles, and gates Polkit writes.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{
    SystemOpsError, WirelessBatterySnapshot, install_peripheral_udev_rules_via_polkit,
    probe_wireless_battery_snapshot, scan_pac_files, set_bluez_experimental_via_polkit,
};

use super::classify_and_links::{
    WirelessHomeFix, format_pacnew_attention_copy, summarize_pacnew_report, wireless_fix_copy,
};
use super::health_render::{
    HealthCtx, HealthTileSyncFn, WirelessChipSyncFn, render_health, rerun_health_audit,
};
use crate::domains::{
    BadgeKind, DomainCoordinator, clear_box_children, configure_ellipsize, confirm_action,
    make_pill_button, safe_icon, set_badge_state, set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

/// Build and attach the 3 attention/remediation strips inside Card 1 (`ov_body`):
/// 1. 7-Layer Health & One-Click Auto-Fix banner (`"home-autofix"`).
/// 2. Bounded `.pacnew`/`.pacsave` attention banner (gracefully hidden when 0 pending).
/// 3. Wireless battery readiness strip (gracefully hidden when no permissions/BlueZ needed).
#[allow(clippy::too_many_arguments)]
pub(in crate::domains::home_dashboard) fn attach_autofix_strips(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    scroller: &gtk4::ScrolledWindow,
    ov_body: &gtk4::Box,
    hero_badge: &gtk4::Label,
    hero_badge_btn: &gtk4::Button,
    sync_health_tile: HealthTileSyncFn,
    on_wireless_snapshot: WirelessChipSyncFn,
    loc: UiLocale,
) {
    // 1. 7-Layer Health & Auto-Fix Banner (`"home-autofix"`)
    let banner = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    banner.add_css_class("nd-autofix-banner");
    let banner_head = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let summary_inner = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let summary_icon = safe_icon(Some("emblem-ok-symbolic"), "emblem-default-symbolic");
    summary_icon.set_pixel_size(20);
    summary_icon.add_css_class("nd-autofix-icon");
    let summary_lbl = gtk4::Label::new(None);
    summary_lbl.add_css_class("nd-row-title");
    summary_lbl.set_halign(gtk4::Align::Fill);
    summary_lbl.set_hexpand(true);
    summary_lbl.set_wrap(true);
    summary_lbl.set_xalign(0.0);
    summary_inner.append(&summary_icon);
    summary_inner.append(&summary_lbl);
    let summary_trigger = gtk4::Button::builder().child(&summary_inner).build();
    summary_trigger.add_css_class("nd-autofix-trigger");
    summary_trigger.set_hexpand(true);
    set_pointer(&summary_trigger);

    let review_btn = make_pill_button(tr(loc, "立即查看", "Review Now"), true);
    review_btn.set_valign(gtk4::Align::Center);
    review_btn.set_visible(false);

    let rerun_btn = make_pill_button(tr(loc, "重新体检", "Re-check"), false);
    rerun_btn.set_valign(gtk4::Align::Center);
    rerun_btn.set_tooltip_text(Some(tr(
        loc,
        "重新运行七层整机体检",
        "Run the 7-layer health check again",
    )));
    banner_head.append(&summary_trigger);
    banner_head.append(&review_btn);
    banner_head.append(&rerun_btn);
    let issues_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    banner.append(&banner_head);
    banner.append(&issues_box);
    ov_body.append(&banner);
    coord.register_card("home-autofix", scroller, &banner);

    // 2. Arch `.pacnew`/`.pacsave` Attention Strip (hidden gracefully unless >= 1 pending)
    let pacnew_strip = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    pacnew_strip.add_css_class("nd-autofix-banner");
    pacnew_strip.add_css_class("warn");
    pacnew_strip.set_visible(false);

    let pacnew_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let pacnew_icon = safe_icon(Some("dialog-warning-symbolic"), "emblem-important-symbolic");
    pacnew_icon.set_pixel_size(18);
    pacnew_icon.add_css_class("nd-autofix-icon");
    pacnew_icon.set_valign(gtk4::Align::Center);

    let pacnew_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    pacnew_col.set_hexpand(true);

    let pacnew_title_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let pacnew_title = gtk4::Label::new(Some(tr(
        loc,
        "发现待处理的 .pacnew / .pacsave 配置残留",
        "Pending .pacnew / .pacsave Config Residuals",
    )));
    pacnew_title.add_css_class("nd-row-title");
    pacnew_title.set_halign(gtk4::Align::Start);
    configure_ellipsize(&pacnew_title, 48);

    let pacnew_badge = gtk4::Label::new(None);
    set_badge_state(&pacnew_badge, BadgeKind::Warn, tr(loc, "检查中", "Checking"));
    pacnew_badge.add_css_class("nd-tabular");
    pacnew_badge.set_valign(gtk4::Align::Center);
    pacnew_title_row.append(&pacnew_title);
    pacnew_title_row.append(&pacnew_badge);

    let pacnew_desc = gtk4::Label::new(Some(tr(
        loc,
        "正在后台只读扫描 /etc 中的软件包更新残留配置文件…",
        "Scanning /etc in the background for pending package config residuals...",
    )));
    pacnew_desc.add_css_class("nd-caption");
    pacnew_desc.set_halign(gtk4::Align::Start);
    pacnew_desc.set_xalign(0.0);
    pacnew_desc.set_wrap(true);

    let pacnew_samples = gtk4::Label::new(None);
    pacnew_samples.add_css_class("nd-caption");
    pacnew_samples.add_css_class("nd-user-content");
    pacnew_samples.set_halign(gtk4::Align::Start);
    configure_ellipsize(&pacnew_samples, 64);
    pacnew_samples.set_visible(false);

    pacnew_col.append(&pacnew_title_row);
    pacnew_col.append(&pacnew_desc);
    pacnew_col.append(&pacnew_samples);

    let pacnew_jump_btn = gtk4::Button::with_label(tr(loc, "前往合并处理", "Resolve Diffs"));
    pacnew_jump_btn.add_css_class("nd-action-primary");
    pacnew_jump_btn.set_valign(gtk4::Align::Center);
    pacnew_jump_btn.set_tooltip_text(Some(tr(
        loc,
        "跳转到配置中心查看差异并安全合并或清理",
        "Jump to Configs & Audit to inspect diffs and resolve safely",
    )));
    set_pointer(&pacnew_jump_btn);
    {
        let coord_pac = coord.clone();
        pacnew_jump_btn.connect_clicked(move |_| {
            coord_pac.navigate_to(StudioTab::ConfigsAudit, "pacnew-resolver");
        });
    }

    pacnew_row.append(&pacnew_icon);
    pacnew_row.append(&pacnew_col);
    pacnew_row.append(&pacnew_jump_btn);
    pacnew_strip.append(&pacnew_row);
    ov_body.append(&pacnew_strip);

    let pacnew_scan_seq = Rc::new(Cell::new(0_u64));
    let refresh_pacnew: Rc<dyn Fn()> = {
        let rt_p = runtime.clone();
        let coord_p = coord.clone();
        let seq_ref = Rc::clone(&pacnew_scan_seq);
        let strip_w = pacnew_strip.clone();
        let badge_w = pacnew_badge.clone();
        let desc_w = pacnew_desc.clone();
        let samples_w = pacnew_samples.clone();

        Rc::new(move || {
            let seq = seq_ref.get().wrapping_add(1);
            seq_ref.set(seq);
            let seq_chk = Rc::clone(&seq_ref);
            let strip_d = strip_w.clone();
            let badge_d = badge_w.clone();
            let desc_d = desc_w.clone();
            let samples_d = samples_w.clone();

            coord_p.spawn_scoped(
                &rt_p,
                async move {
                    tokio::time::timeout(
                        Duration::from_secs(5),
                        tokio::task::spawn_blocking(scan_pac_files),
                    )
                    .await
                    .ok()
                    .and_then(Result::ok)
                },
                move |report_opt| {
                    if seq_chk.get() != seq {
                        return;
                    }
                    let Some(summary) = report_opt.as_ref().and_then(summarize_pacnew_report) else {
                        strip_d.set_visible(false);
                        return;
                    };
                    let (badge_txt, desc_txt) = format_pacnew_attention_copy(&summary, loc);
                    set_badge_state(&badge_d, BadgeKind::Warn, &badge_txt);
                    desc_d.set_text(&desc_txt);
                    if summary.sample_paths.is_empty() {
                        samples_d.set_visible(false);
                    } else {
                        let joined = summary.sample_paths.join(", ");
                        let text = if summary.extra_count > 0 {
                            format!("{joined} (+{})", summary.extra_count)
                        } else {
                            joined
                        };
                        samples_d.set_text(&text);
                        samples_d.set_tooltip_text(Some(&text));
                        samples_d.set_visible(true);
                    }
                    strip_d.set_visible(true);
                },
            );
        })
    };
    {
        let rp = Rc::clone(&refresh_pacnew);
        coord.on_hydrated_once(move || rp());
    }

    // Wire the 7-layer health strip now that `refresh_pacnew` exists.
    let top_target: Rc<Cell<(StudioTab, &'static str)>> =
        Rc::new(Cell::new((StudioTab::ConfigsAudit, "system-audit")));
    {
        let target_c = Rc::clone(&top_target);
        let coord_c = coord.clone();
        hero_badge_btn.connect_clicked(move |_| {
            let (tab, card) = target_c.get();
            coord_c.navigate_to(tab, card);
        });
    }
    {
        let target_c = Rc::clone(&top_target);
        let coord_c = coord.clone();
        review_btn.connect_clicked(move |_| {
            let (tab, card) = target_c.get();
            coord_c.navigate_to(tab, card);
        });
    }
    {
        let target_c = Rc::clone(&top_target);
        let coord_c = coord.clone();
        summary_trigger.connect_clicked(move |_| {
            let (tab, card) = target_c.get();
            coord_c.navigate_to(tab, card);
        });
    }

    let health_ctx = HealthCtx {
        runtime: runtime.clone(),
        coord: coord.clone(),
        loc,
        banner,
        summary_trigger,
        summary_icon,
        summary_lbl,
        review_btn,
        issues_box,
        rerun_btn: rerun_btn.clone(),
        hero_badge: hero_badge.clone(),
        hero_badge_btn: hero_badge_btn.clone(),
        top_target,
        sync_health_tile,
        refresh_pacnew,
        firewall_backend_present: Rc::new(Cell::new(None)),
        last_report: Rc::new(RefCell::new(initial.health_audit.clone())),
        busy: Rc::new(Cell::new(false)),
    };
    render_health(&health_ctx, initial.health_audit.as_ref());
    if runtime.read_only_mode {
        rerun_btn.set_sensitive(false);
        rerun_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    } else {
        let ctx_c = health_ctx;
        rerun_btn.connect_clicked(move |_| rerun_health_audit(&ctx_c, true));
    }

    // 3. Compact wireless battery readiness strip (hidden unless permissions/BlueZ fix needed)
    let wireless_strip = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    wireless_strip.add_css_class("nd-autofix-banner");
    wireless_strip.add_css_class("warn");
    wireless_strip.set_visible(false);

    let wireless_strip_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let wireless_strip_icon =
        safe_icon(Some("battery-good-symbolic"), "dialog-warning-symbolic");
    wireless_strip_icon.set_pixel_size(18);
    wireless_strip_icon.add_css_class("nd-autofix-icon");
    let wireless_strip_title = gtk4::Label::new(Some(tr(
        loc,
        "无线外设电量就绪提示",
        "Wireless Peripheral Battery Readiness",
    )));
    wireless_strip_title.add_css_class("nd-nav-title");
    wireless_strip_title.set_halign(gtk4::Align::Start);
    wireless_strip_title.set_hexpand(true);
    let wireless_hub_btn = make_pill_button(tr(loc, "无线电量中心", "Battery Hub"), false);
    wireless_hub_btn.set_valign(gtk4::Align::Center);
    {
        let coord_jump = coord.clone();
        wireless_hub_btn.connect_clicked(move |_| {
            coord_jump.navigate_to(StudioTab::PerformanceGaming, "perf-wireless-battery");
        });
    }
    wireless_strip_hdr.append(&wireless_strip_icon);
    wireless_strip_hdr.append(&wireless_strip_title);
    wireless_strip_hdr.append(&wireless_hub_btn);

    let wireless_rows_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    wireless_strip.append(&wireless_strip_hdr);
    wireless_strip.append(&wireless_rows_box);
    ov_body.append(&wireless_strip);

    type RefreshSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
    let bt_adapter_present = initial.bluetooth.adapter.is_some();
    let wireless_busy = Rc::new(Cell::new(false));
    let wireless_refresh_slot: RefreshSlot = Rc::new(RefCell::new(None));

    let run_wireless_fix: Rc<dyn Fn(WirelessHomeFix, gtk4::Button)> = {
        let rt_f = runtime.clone();
        let coord_f = coord.clone();
        let busy_f = Rc::clone(&wireless_busy);
        let slot_f = Rc::clone(&wireless_refresh_slot);
        Rc::new(move |fix: WirelessHomeFix, btn: gtk4::Button| {
            if rt_f.read_only_mode || busy_f.get() {
                return;
            }
            let (heading, body, accept, success) = wireless_fix_copy(fix, loc);
            let rt_bg = rt_f.clone();
            let coord_bg = coord_f.clone();
            let busy_bg = Rc::clone(&busy_f);
            let slot_bg = Rc::clone(&slot_f);
            let btn_bg = btn.clone();

            confirm_action(Some(&btn), heading, body, accept, move || {
                busy_bg.set(true);
                btn_bg.set_sensitive(false);

                let coord_done = coord_bg.clone();
                let busy_done = Rc::clone(&busy_bg);
                let slot_done = Rc::clone(&slot_bg);
                let btn_done = btn_bg.clone();

                coord_bg.spawn_scoped(
                    &rt_bg,
                    async move {
                        tokio::task::spawn_blocking(move || match fix {
                            WirelessHomeFix::PeripheralUdevAccess => {
                                install_peripheral_udev_rules_via_polkit()
                            }
                            WirelessHomeFix::BluezBatteryReporting => {
                                set_bluez_experimental_via_polkit(true)
                            }
                        })
                        .await
                        .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))?
                    },
                    move |res| {
                        busy_done.set(false);
                        btn_done.set_sensitive(true);
                        match res {
                            Ok(()) => {
                                coord_done.toast(success);
                                if let Some(ref rf) = *slot_done.borrow() {
                                    rf();
                                }
                            }
                            Err(SystemOpsError::PermissionDenied(_)) => coord_done.toast(tr(
                                loc,
                                "已取消系统授权，设置保持不变。",
                                "Authorization cancelled; nothing was changed.",
                            )),
                            Err(err) => {
                                let msg = match loc {
                                    UiLocale::ZhCn => format!("修复未能完成：{err}"),
                                    UiLocale::EnUs => format!("The fix did not complete: {err}"),
                                };
                                coord_done.toast(&msg);
                            }
                        }
                    },
                );
            });
        })
    };

    let apply_wireless_home: Rc<dyn Fn(&WirelessBatterySnapshot)> = {
        let rt_w = runtime.clone();
        let strip_w = wireless_strip.clone();
        let rows_w = wireless_rows_box;
        let chip_cb = on_wireless_snapshot;
        let fix_fn = Rc::clone(&run_wireless_fix);

        Rc::new(move |snap: &WirelessBatterySnapshot| {
            // 1. Update Quick Controls header wireless battery summary chip
            chip_cb(snap);

            // 2. Update actionable wireless readiness rows
            clear_box_children(&rows_w);
            let perm_devices: Vec<&str> = snap
                .devices
                .iter()
                .filter(|d| d.needs_udev_permission)
                .map(|d| d.name.trim())
                .filter(|n| !n.is_empty())
                .collect();
            let needs_udev = snap.devices.iter().any(|d| d.needs_udev_permission);
            let needs_bluez =
                snap.bluez_experimental_enabled == Some(false) && bt_adapter_present;

            if !needs_udev && !needs_bluez {
                strip_w.set_visible(false);
                return;
            }
            strip_w.set_visible(true);

            if needs_udev {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                row.add_css_class("nd-autofix-row");

                let badge = gtk4::Label::new(None);
                set_badge_state(
                    &badge,
                    BadgeKind::Warn,
                    tr(loc, "外设权限", "Permissions"),
                );
                badge.set_valign(gtk4::Align::Center);

                let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                col.set_hexpand(true);
                let title = gtk4::Label::new(Some(tr(
                    loc,
                    "检测到无线外设电量节点缺少当前会话读取权限",
                    "Wireless peripheral battery node lacks desktop session read access",
                )));
                title.add_css_class("nd-row-title");
                title.set_halign(gtk4::Align::Start);
                configure_ellipsize(&title, 48);

                let desc = gtk4::Label::new(Some(tr(
                    loc,
                    "安装通用 udev uaccess 规则后即可实时查看 Razer 等无线外设电量。",
                    "Install universal udev uaccess rules to read live battery levels for Razer and compatible peripherals.",
                )));
                desc.add_css_class("nd-caption");
                desc.set_halign(gtk4::Align::Start);
                desc.set_xalign(0.0);
                desc.set_wrap(true);

                col.append(&title);
                col.append(&desc);

                if !perm_devices.is_empty() {
                    let devs_lbl = gtk4::Label::new(Some(&perm_devices.join(", ")));
                    devs_lbl.add_css_class("nd-caption");
                    devs_lbl.add_css_class("nd-user-content");
                    devs_lbl.set_halign(gtk4::Align::Start);
                    configure_ellipsize(&devs_lbl, 48);
                    col.append(&devs_lbl);
                }

                let btn = gtk4::Button::with_label(tr(
                    loc,
                    "一键修复外设电量权限",
                    "Fix Peripheral Battery Access",
                ));
                btn.add_css_class("nd-action-primary");
                btn.set_valign(gtk4::Align::Center);
                set_pointer(&btn);
                if rt_w.read_only_mode {
                    btn.set_sensitive(false);
                    btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
                } else {
                    let fx = Rc::clone(&fix_fn);
                    btn.connect_clicked(move |b| {
                        fx(WirelessHomeFix::PeripheralUdevAccess, b.clone());
                    });
                }

                row.append(&badge);
                row.append(&col);
                row.append(&btn);
                rows_w.append(&row);
            }

            if needs_bluez {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                row.add_css_class("nd-autofix-row");

                let badge = gtk4::Label::new(None);
                set_badge_state(&badge, BadgeKind::Warn, tr(loc, "蓝牙电量", "BlueZ"));
                badge.set_valign(gtk4::Align::Center);

                let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                col.set_hexpand(true);
                let title = gtk4::Label::new(Some(tr(
                    loc,
                    "未开启 BlueZ 蓝牙外设电量报告",
                    "Bluetooth Battery Reporting (BlueZ) is Disabled",
                )));
                title.add_css_class("nd-row-title");
                title.set_halign(gtk4::Align::Start);
                configure_ellipsize(&title, 48);

                let desc = gtk4::Label::new(Some(tr(
                    loc,
                    "启用 /etc/bluetooth/main.conf 实验电量接口后，可上报更多蓝牙耳机、鼠标与手柄电量。",
                    "Enable Experimental mode in /etc/bluetooth/main.conf to report battery levels for more Bluetooth peripherals.",
                )));
                desc.add_css_class("nd-caption");
                desc.set_halign(gtk4::Align::Start);
                desc.set_xalign(0.0);
                desc.set_wrap(true);

                col.append(&title);
                col.append(&desc);

                let btn = gtk4::Button::with_label(tr(
                    loc,
                    "一键开启蓝牙电量报告",
                    "Enable Bluetooth Battery Reporting",
                ));
                btn.add_css_class("nd-action-primary");
                btn.set_valign(gtk4::Align::Center);
                set_pointer(&btn);
                if rt_w.read_only_mode {
                    btn.set_sensitive(false);
                    btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
                } else {
                    let fx = Rc::clone(&fix_fn);
                    btn.connect_clicked(move |b| {
                        fx(WirelessHomeFix::BluezBatteryReporting, b.clone());
                    });
                }

                row.append(&badge);
                row.append(&col);
                row.append(&btn);
                rows_w.append(&row);
            }
        })
    };

    let refresh_wireless: Rc<dyn Fn()> = {
        let rt_p = runtime.clone();
        let coord_p = coord.clone();
        let apply_fn = Rc::clone(&apply_wireless_home);
        Rc::new(move || {
            let apply_done = Rc::clone(&apply_fn);
            coord_p.spawn_scoped(
                &rt_p,
                async move { probe_wireless_battery_snapshot(None).await },
                move |snap| apply_done(&snap),
            );
        })
    };
    *wireless_refresh_slot.borrow_mut() = Some(Rc::clone(&refresh_wireless));
    {
        let slot_clear = Rc::clone(&wireless_refresh_slot);
        wireless_strip.connect_destroy(move |_| {
            slot_clear.borrow_mut().take();
        });
    }
    {
        let rw = Rc::clone(&refresh_wireless);
        coord.on_hydrated_once(move || rw());
    }
}
