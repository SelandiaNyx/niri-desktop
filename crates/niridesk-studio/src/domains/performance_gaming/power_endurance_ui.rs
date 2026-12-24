//! Card `"perf-power-endurance"` — Pure-Rust `sysfs` laptop/desktop power telemetry, battery
//! endurance estimator, ACPI `platform_profile`, and `98-niridesk-power-tune.conf` presets.
//!
//! - **What this file owns**:
//!   - 3-value telemetry summary strip (live wattage, battery/AC + ETA, health/cycles or profile).
//!   - Dynamic ACPI `platform_profile` selector (hidden cleanly when unsupported).
//!   - 3-tier power-saving policy selector (`MaxEndurance` / `Balanced` / `MaxPerformance`) via
//!     single-prompt Polkit confirmation (`confirm_suggested`).
//!   - Collapsible disclosure listing PCIe ASPM, SATA ALPM, CPU EPP, NMI watchdog, and `hwmon` rails.
//! - **Does NOT own**: USB autosuspend or battery charge limits (`hwmon_usb_power.rs`).
//! - **Safety invariants**: All `sysfs` probes and Polkit writes run off the GTK main thread via
//!   `coord.spawn_scoped(async move { tokio::task::spawn_blocking(...).await })`; dynamic hardware
//!   labels carry `.nd-user-content`.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::os_convergence::{
    PowerEnduranceSnapshot, PowerSavingPreset, apply_platform_profile_via_polkit,
    apply_power_saving_preset_via_polkit, probe_power_endurance,
};

use super::confirm_suggested;
use super::hwmon_usb_power::format_polkit_err;
use crate::domains::{
    DomainCoordinator, build_disclosure, build_list, build_list_row, build_section_card,
    build_segmented, clear_box_children, make_pill_button,
};
use crate::runtime::StudioRuntime;

fn format_eta(mins: u32, loc: UiLocale) -> String {
    let h = mins / 60;
    let m = mins % 60;
    match loc {
        UiLocale::ZhCn if h > 0 => format!("{h} 小时 {m} 分钟"),
        UiLocale::ZhCn => format!("{m} 分钟"),
        UiLocale::EnUs if h > 0 => format!("{h}h {m}m"),
        UiLocale::EnUs => format!("{m}m"),
    }
}

/// Build Domain 6 card `"perf-power-endurance"` inside Sub-tab `"power-usb"`.
pub(in crate::domains::performance_gaming) fn build_power_endurance_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "功耗估算与精细续航策略", "Power Telemetry & Endurance"),
        Some(tr(
            loc,
            "直接读取内核 sysfs 估算整机功耗、电池健康与剩余续航，并可通过 tmpfiles.d 持久化节能策略。",
            "Read kernel sysfs directly for wattage, battery health, and runtime estimates, with persistent tmpfiles.d power tuning.",
        )),
    );

    let refresh_btn = make_pill_button(tr(loc, "刷新", "Refresh"), false);
    actions.append(&refresh_btn);

    let summary_list = build_list();
    let policy_list = build_list();
    let profile_row = build_list_row(
        Some("speedometer-symbolic"),
        tr(loc, "ACPI 平台性能档位", "ACPI Platform Profile"),
        None,
        false,
    );
    profile_row.root.set_visible(false);
    let profile_controls = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    profile_row.trailing.append(&profile_controls);
    policy_list.append(&profile_row.root);

    let tune_row = build_list_row(
        Some("battery-good-symbolic"),
        tr(loc, "节能调优策略", "Power-Saving Policy"),
        Some(tr(
            loc,
            "独立写入 98-niridesk-power-tune.conf，仅应用本机支持的 sysfs 节点",
            "Writes isolated 98-niridesk-power-tune.conf touching only supported sysfs knobs",
        )),
        false,
    );
    let preset_opts = [
        (
            PowerSavingPreset::MaxEndurance,
            tr(loc, "极致续航", "Endurance"),
            None,
        ),
        (
            PowerSavingPreset::Balanced,
            tr(loc, "均衡", "Balanced"),
            None,
        ),
        (
            PowerSavingPreset::MaxPerformance,
            tr(loc, "性能", "Perf"),
            None,
        ),
    ];
    let status_lbl = gtk4::Label::new(Some(""));
    status_lbl.add_css_class("nd-caption");
    status_lbl.set_halign(gtk4::Align::Start);
    status_lbl.set_xalign(0.0);
    status_lbl.set_wrap(true);

    // Weak slot allows Polkit callbacks to re-probe live sysfs state without an Rc cycle.
    type RefreshSlot = Rc<RefCell<Option<Weak<dyn Fn()>>>>;
    let refresh_slot: RefreshSlot = Rc::new(RefCell::new(None));

    let preset_seg = {
        let rt = runtime.clone();
        let cd = coord.clone();
        let card_parent = card.clone();
        let lbl_c = status_lbl.clone();
        let ref_slot = Rc::clone(&refresh_slot);
        let ro = runtime.read_only_mode;
        build_segmented(&preset_opts, PowerSavingPreset::Balanced, move |preset| {
            if ro {
                return;
            }
            let rt_ok = rt.clone();
            let cd_ok = cd.clone();
            let lbl_ok = lbl_c.clone();
            let slot_ok = Rc::clone(&ref_slot);
            confirm_suggested(
                Some(&card_parent),
                tr(loc, "应用系统节能策略？", "Apply Power-Saving Policy?"),
                tr(
                    loc,
                    "将通过 Polkit 写入并立即生效 /etc/tmpfiles.d/98-niridesk-power-tune.conf，可随时切换恢复。",
                    "Writes and applies /etc/tmpfiles.d/98-niridesk-power-tune.conf via Polkit. Reversible at any time.",
                ),
                tr(loc, "授权应用", "Authorize"),
                loc,
                move || {
                    cd_ok.spawn_scoped(
                        &rt_ok,
                        async move {
                            tokio::task::spawn_blocking(move || {
                                apply_power_saving_preset_via_polkit(preset)
                            })
                            .await
                        },
                        move |res| match res {
                            Ok(Ok(_)) => {
                                lbl_ok.set_text(tr(
                                    loc,
                                    "已写入并应用系统节能策略",
                                    "Power-saving policy written and applied",
                                ));
                                if let Some(refresh_fn) = slot_ok
                                    .borrow()
                                    .as_ref()
                                    .and_then(Weak::upgrade)
                                {
                                    refresh_fn();
                                }
                            }
                            Ok(Err(err)) => {
                                let msg = format_polkit_err(
                                    &err,
                                    "已取消授权",
                                    "Authorization cancelled",
                                    "应用失败",
                                    "Apply failed",
                                    loc,
                                );
                                lbl_ok.set_text(&msg);
                            }
                            Err(_) => {
                                lbl_ok.set_text(tr(
                                    loc,
                                    "后台任务异常中止",
                                    "Background task aborted",
                                ));
                            }
                        },
                    );
                },
                || {},
            );
        })
    };
    preset_seg.container.set_sensitive(!runtime.read_only_mode);
    tune_row.trailing.append(&preset_seg.container);
    policy_list.append(&tune_row.root);

    let details_list = build_list();
    let details_disc = build_disclosure(
        tr(loc, "底层 sysfs 功耗参数与传感器", "Low-Level sysfs Knobs & Power Rails"),
        None,
        false,
        &details_list,
    );

    body.append(&summary_list);
    body.append(&policy_list);
    body.append(&status_lbl);
    body.append(&details_disc);

    let do_refresh: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let cd = coord.clone();
        let sum_l = summary_list.clone();
        let det_l = details_list.clone();
        let prof_row = profile_row.root.clone();
        let prof_ctrl = profile_controls.clone();
        let lbl_r = status_lbl.clone();
        let slot_r = Rc::clone(&refresh_slot);
        let ro = runtime.read_only_mode;
        Rc::new(move || {
            let rt_bg = rt.clone();
            let cd_bg = cd.clone();
            let sum_d = sum_l.clone();
            let det_d = det_l.clone();
            let pr_d = prof_row.clone();
            let pc_d = prof_ctrl.clone();
            let lbl_d = lbl_r.clone();
            let slot_d = Rc::clone(&slot_r);
            cd.spawn_scoped(
                &rt,
                async move { tokio::task::spawn_blocking(probe_power_endurance).await },
                move |res| {
                    let Ok(snap): Result<PowerEnduranceSnapshot, _> = res else {
                        return;
                    };
                    clear_box_children(&sum_d);
                    clear_box_children(&det_d);
                    clear_box_children(&pc_d);

                    // 1. Live power draw row
                    let watts_text = snap
                        .total_measured_watts
                        .map_or_else(|| tr(loc, "暂不可用", "Unavailable").to_string(), |w| format!("{w:.1}W"));
                    let ac_text = match snap.ac_online {
                        Some(true) => tr(loc, "AC 外部供电", "AC Connected"),
                        Some(false) => tr(loc, "电池供电", "On Battery"),
                        None => tr(loc, "台式供电", "Desktop Power"),
                    };
                    let pwr_row = build_list_row(
                        Some("power-profile-balanced-symbolic"),
                        &watts_text,
                        Some(ac_text),
                        false,
                    );
                    sum_d.append(&pwr_row.root);

                    // 2. Battery endurance / health row (or clean desktop fallback)
                    if let Some(ref bat) = snap.battery {
                        let eta = bat
                            .estimated_minutes
                            .map(|m| format_eta(m, loc))
                            .unwrap_or_else(|| tr(loc, "计算中", "Estimating").to_string());
                        let title = format!("{} {}%", bat.name, bat.capacity_percent);
                        let mut parts = vec![eta];
                        if let Some(hp) = bat.health_percent {
                            parts.push(match loc {
                                UiLocale::ZhCn => format!("健康度 {hp:.0}%"),
                                UiLocale::EnUs => format!("Health {hp:.0}%"),
                            });
                        }
                        if let Some(cyc) = bat.cycle_count {
                            parts.push(match loc {
                                UiLocale::ZhCn => format!("循环 {cyc}"),
                                UiLocale::EnUs => format!("Cycles {cyc}"),
                            });
                        }
                        let sub = parts.join(" · ");
                        let bat_row = build_list_row(
                            Some("battery-full-symbolic"),
                            &title,
                            Some(&sub),
                            false,
                        );
                        bat_row.title.add_css_class("nd-user-content");
                        sum_d.append(&bat_row.root);
                    } else {
                        let desk_row = build_list_row(
                            Some("computer-symbolic"),
                            tr(loc, "未检测到内置电池", "No Built-in Battery"),
                            Some(tr(
                                loc,
                                "台式硬件已自动跳过续航估算，保留功耗传感与节能策略",
                                "Runtime estimates skipped on desktop; power rails and policies remain available",
                            )),
                            false,
                        );
                        sum_d.append(&desk_row.root);
                    }

                    // 3. Dynamic ACPI platform_profile controls (when supported)
                    if !snap.platform_profile_choices.is_empty() {
                        pr_d.set_visible(true);
                        let current = snap.platform_profile.clone().unwrap_or_default();
                        for choice in &snap.platform_profile_choices {
                            let btn = make_pill_button(choice, *choice == current);
                            btn.add_css_class("nd-user-content");
                            btn.set_sensitive(!ro);
                            let ch = choice.clone();
                            let rt_p = rt_bg.clone();
                            let cd_p = cd_bg.clone();
                            let lbl_p = lbl_d.clone();
                            let slot_p = Rc::clone(&slot_d);
                            btn.connect_clicked(move |_| {
                                let c = ch.clone();
                                let lbl_cb = lbl_p.clone();
                                let slot_cb = Rc::clone(&slot_p);
                                cd_p.spawn_scoped(
                                    &rt_p,
                                    async move {
                                        tokio::task::spawn_blocking(move || {
                                            apply_platform_profile_via_polkit(&c)
                                        })
                                        .await
                                    },
                                    move |res| match res {
                                        Ok(Ok(())) => {
                                            lbl_cb.set_text(tr(
                                                loc,
                                                "已切换 ACPI 平台性能档位",
                                                "ACPI platform profile updated",
                                            ));
                                            if let Some(refresh_fn) = slot_cb
                                                .borrow()
                                                .as_ref()
                                                .and_then(Weak::upgrade)
                                            {
                                                refresh_fn();
                                            }
                                        }
                                        Ok(Err(err)) => {
                                            let msg = format_polkit_err(
                                                &err,
                                                "已取消授权",
                                                "Authorization cancelled",
                                                "切换失败",
                                                "Switch failed",
                                                loc,
                                            );
                                            lbl_cb.set_text(&msg);
                                        }
                                        Err(_) => {
                                            lbl_cb.set_text(tr(
                                                loc,
                                                "后台任务异常中止",
                                                "Background task aborted",
                                            ));
                                        }
                                    },
                                );
                            });
                            pc_d.append(&btn);
                        }
                    } else {
                        pr_d.set_visible(false);
                    }

                    // 4. Low-level sysfs knobs & non-suspended hwmon rails
                    for (label, val) in [
                        (
                            tr(loc, "PCIe ASPM 策略", "PCIe ASPM Policy"),
                            snap.pcie_aspm_policy.as_deref(),
                        ),
                        (
                            tr(loc, "SATA ALPM 策略", "SATA ALPM Policy"),
                            snap.sata_alpm_policy.as_deref(),
                        ),
                        (
                            tr(loc, "CPU EPP 偏好", "CPU EPP Preference"),
                            snap.cpu_epp.as_deref(),
                        ),
                    ] {
                        let r = build_list_row(
                            None,
                            label,
                            Some(val.unwrap_or(tr(loc, "不支持", "Unavailable"))),
                            false,
                        );
                        if val.is_some()
                            && let Some(sub) = &r.subtitle
                        {
                            sub.add_css_class("nd-user-content");
                        }
                        det_d.append(&r.root);
                    }

                    let nmi_txt = match snap.nmi_watchdog_enabled {
                        Some(true) => tr(loc, "已开启", "Enabled"),
                        Some(false) => tr(loc, "已关闭", "Disabled"),
                        None => tr(loc, "不支持", "Unavailable"),
                    };
                    det_d.append(&build_list_row(None, tr(loc, "NMI 看门狗", "NMI Watchdog"), Some(nmi_txt), false).root);

                    for rail in &snap.power_rails {
                        let w = format!("{:.2}W", rail.watts);
                        let r = build_list_row(None, &rail.label, Some(&w), false);
                        r.title.add_css_class("nd-user-content");
                        det_d.append(&r.root);
                    }
                },
            );
        })
    };

    *refresh_slot.borrow_mut() = Some(Rc::downgrade(&do_refresh));
    {
        let r = Rc::clone(&do_refresh);
        refresh_btn.connect_clicked(move |_| r());
    }
    do_refresh();

    card
}
