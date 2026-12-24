//! Live snapshot syncing, Governor/EPP pill rebuilds, async probe refresh slot, and Turbo Boost
//! Polkit switch wiring for Card `"perf-scx-silicon"`.
//!
//! - **Owns**: `attach_silicon_refresh`.
//! - **Lifecycle invariant**: Breaks `refresh_slot` on `card.connect_destroy` to avoid `Rc` cycles.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    ScxSchedulerChoice, SystemOpsError, set_cpu_epp_via_polkit, set_cpu_governor_via_polkit,
    set_cpu_turbo_via_polkit,
};

use super::formatters::{
    SiliconSnapshot, effective_epp_for_ui, format_polkit_outcome_err, format_scx_ops_short,
    localized_epp_label, localized_governor_label_for, probe_silicon_snapshot, scx_full_tooltip,
};
use super::scx_card_widgets::SiliconCardWidgets;
use crate::domains::{BadgeKind, DomainCoordinator, make_pill_button, set_badge_state};
use crate::runtime::StudioRuntime;

pub(super) fn attach_silicon_refresh(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    w: SiliconCardWidgets,
    loc: UiLocale,
) {
    let SiliconCardWidgets {
        card,
        scx_badge,
        scx_service_badge,
        scx_ops_badge,
        btn_refresh,
        scx_seg,
        scx_desc_lbl,
        scx_hint_row,
        scx_hint_lbl,
        scx_install_btn,
        cpu_freq_badge,
        cpu_driver_badge,
        cpu_model_val,
        gov_row,
        gov_flow,
        epp_row,
        epp_flow,
        epp_hint_row,
        turbo_state_lbl,
        turbo_switch,
        cpu_fallback_row,
        cpu_fallback_lbl,
        busy_scx,
        busy_cpu,
        current_scx_choice,
        turbo_syncing,
        refresh_slot,
        refresh_slot_weak,
        init_cpu_model,
    } = w;

    let apply_snapshot: Rc<dyn Fn(&SiliconSnapshot)> = {
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let scx_b = scx_badge.clone();
        let scx_svc_b = scx_service_badge;
        let scx_ops_b = scx_ops_badge;
        let scx_seg_c = scx_seg;
        let scx_desc = scx_desc_lbl;
        let scx_hint_r = scx_hint_row;
        let scx_hint = scx_hint_lbl;
        let scx_inst = scx_install_btn;
        let busy_s = Rc::clone(&busy_scx);
        let cur_scx = Rc::clone(&current_scx_choice);

        let freq_b = cpu_freq_badge;
        let drv_b = cpu_driver_badge;
        let model_v = cpu_model_val;
        let g_row = gov_row;
        let g_flow = gov_flow;
        let e_row = epp_row;
        let e_flow = epp_flow;
        let e_hint = epp_hint_row;
        let t_lbl = turbo_state_lbl;
        let t_sw = turbo_switch.clone();
        let t_sync = Rc::clone(&turbo_syncing);
        let fb_row = cpu_fallback_row;
        let fb_lbl = cpu_fallback_lbl;
        let busy_cp = Rc::clone(&busy_cpu);
        let ref_slot_w = refresh_slot_weak.clone();

        Rc::new(move |snap: &SiliconSnapshot| {
            // 1. Update `sched_ext` section
            let scx = &snap.scx;
            cur_scx.set(scx.active_choice);
            if !scx.kernel_supported {
                set_badge_state(
                    &scx_b,
                    BadgeKind::Warn,
                    tr(loc, "内核不支持 sched_ext", "sched_ext Unsupported"),
                );
            } else if scx.state == "enabled" && scx.active_choice != ScxSchedulerChoice::DefaultEevdf
            {
                set_badge_state(
                    &scx_b,
                    BadgeKind::Ok,
                    tr(loc, "sched_ext 运行中", "sched_ext Active"),
                );
            } else {
                set_badge_state(
                    &scx_b,
                    BadgeKind::Accent,
                    tr(loc, "EEVDF 原生调度", "EEVDF Built-In"),
                );
            }

            if scx.scx_service_enabled {
                set_badge_state(
                    &scx_svc_b,
                    BadgeKind::Ok,
                    tr(loc, "scx.service 已自启", "scx.service Enabled"),
                );
            } else {
                set_badge_state(
                    &scx_svc_b,
                    BadgeKind::Neutral,
                    tr(loc, "scx.service 未自启", "scx.service Inactive"),
                );
            }

            if let Some(ref ops) = scx.active_ops
                && !ops.trim().is_empty()
            {
                let raw = ops.trim();
                let compact = format_scx_ops_short(raw);
                scx_ops_b.set_text(&compact);
                scx_ops_b.set_tooltip_text(Some(raw));
                scx_ops_b.set_visible(true);
            } else {
                scx_ops_b.set_visible(false);
            }

            let mut missing_any_scx = false;
            scx_seg_c.set_active(scx.active_choice);
            for choice in ScxSchedulerChoice::ALL {
                let installed = scx.installed_schedulers.contains(&choice);
                let usable = choice == ScxSchedulerChoice::DefaultEevdf
                    || (scx.kernel_supported && installed);
                if choice != ScxSchedulerChoice::DefaultEevdf && !installed {
                    missing_any_scx = true;
                }
                if rt_c.read_only_mode {
                    scx_seg_c.set_option_sensitive(choice, false);
                    scx_seg_c.set_option_tooltip(
                        choice,
                        Some(tr(loc, "只读预览模式", "Read-only preview")),
                    );
                } else if busy_s.get() {
                    scx_seg_c.set_option_sensitive(choice, false);
                } else if !usable {
                    scx_seg_c.set_option_sensitive(choice, false);
                    let tip = if !scx.kernel_supported {
                        tr(
                            loc,
                            "当前内核未启用 sched_ext 接口",
                            "Kernel does not expose sched_ext",
                        )
                    } else {
                        tr(
                            loc,
                            "未安装该调度器（需安装 scx-scheds 软件包）",
                            "Scheduler binary not installed (install scx-scheds)",
                        )
                    };
                    scx_seg_c.set_option_tooltip(choice, Some(tip));
                } else {
                    scx_seg_c.set_option_sensitive(choice, true);
                    let full_tip = scx_full_tooltip(choice, loc);
                    scx_seg_c.set_option_tooltip(choice, Some(&full_tip));
                }
            }
            let desc_txt = scx.active_choice.desc(loc.is_zh());
            scx_desc.set_text(desc_txt);
            scx_desc.set_tooltip_text(Some(desc_txt));

            if !scx.kernel_supported {
                scx_hint.set_text(tr(
                    loc,
                    "当前运行内核未启用 sched_ext，系统保持原生 EEVDF 调度。",
                    "Active kernel lacks sched_ext; keeping built-in EEVDF scheduler.",
                ));
                scx_inst.set_visible(false);
                scx_hint_r.set_visible(true);
            } else if missing_any_scx {
                scx_hint.set_text(tr(
                    loc,
                    "灰色选项表示对应二进制未安装；安装 Arch 官方 scx-scheds 软件包即可解锁全部调度器。",
                    "Disabled pills are not installed locally; install the Arch scx-scheds package to unlock all schedulers.",
                ));
                scx_inst.set_visible(true);
                scx_hint_r.set_visible(true);
            } else {
                scx_hint_r.set_visible(false);
            }

            // 2. Update CPU Silicon section
            let cpu = &snap.cpu;
            // Do not conflate `cpu.turbo_backend` with the active cpufreq scaling driver.
            let driver_txt = snap
                .scaling_driver
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| tr(loc, "通用内核", "generic"));
            drv_b.set_text(driver_txt);

            let model_disp = if init_cpu_model.is_empty() {
                driver_txt.to_string()
            } else {
                format!("{init_cpu_model} · {driver_txt}")
            };
            model_v.set_text(&model_disp);

            if cpu.max_mhz > 0 {
                freq_b.set_text(&format!(
                    "{} MHz ({}–{} MHz)",
                    cpu.cur_avg_mhz, cpu.min_mhz, cpu.max_mhz
                ));
            } else {
                freq_b.set_text(tr(loc, "频率未知", "Clock N/A"));
            }

            // Rebuild Governor pills cleanly
            while let Some(child) = g_flow.first_child() {
                g_flow.remove(&child);
            }
            let has_epp = !cpu.available_epps.is_empty();
            if cpu.available_governors.is_empty() {
                g_row.set_visible(false);
            } else {
                g_row.set_visible(true);
                for gov in &cpu.available_governors {
                    let is_active = gov == &cpu.governor;
                    let btn = match localized_governor_label_for(gov, has_epp, loc) {
                        Some(lbl) => make_pill_button(lbl, is_active),
                        None => {
                            let b = make_pill_button(gov, is_active);
                            b.add_css_class("nd-user-content");
                            b
                        }
                    };
                    if rt_c.read_only_mode {
                        btn.set_sensitive(false);
                        btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
                    } else if busy_cp.get() {
                        btn.set_sensitive(false);
                    } else {
                        let gov_owned = gov.clone();
                        let rt_run = rt_c.clone();
                        let coord_run = coord_c.clone();
                        let busy_flag = Rc::clone(&busy_cp);
                        let slot_w = ref_slot_w.clone();
                        let g_flow_lock = g_flow.clone();
                        btn.connect_clicked(move |clicked| {
                            if rt_run.read_only_mode || busy_flag.get() {
                                return;
                            }
                            if is_active {
                                coord_run.toast(tr(
                                    loc,
                                    "当前已处于该调频策略。",
                                    "Already using this governor.",
                                ));
                                return;
                            }
                            let disp_lbl =
                                localized_governor_label_for(&gov_owned, has_epp, loc)
                                    .unwrap_or(&gov_owned);
                            let body = match loc {
                                UiLocale::ZhCn => format!(
                                    "将通过 Polkit 管理员授权把 CPU 调频策略切换为“{disp_lbl}”。是否继续？"
                                ),
                                UiLocale::EnUs => format!(
                                    "Requests Polkit authorization to switch CPU scaling governor to \"{disp_lbl}\". Continue?"
                                ),
                            };
                            let gov_bg = gov_owned.clone();
                            let gov_msg = gov_owned.clone();
                            let rt_inner = rt_run.clone();
                            let coord_fin = coord_run.clone();
                            let busy_fin = Rc::clone(&busy_flag);
                            let slot_fin = slot_w.clone();
                            let g_lock = g_flow_lock.clone();
                            crate::domains::performance_gaming::confirm_suggested(
                                Some(clicked),
                                tr(loc, "切换 CPU 调频策略？", "Switch CPU Governor?"),
                                &body,
                                tr(loc, "授权切换", "Authorize & Switch"),
                                loc,
                                move || {
                                    busy_fin.set(true);
                                    let mut child = g_lock.first_child();
                                    while let Some(c) = child {
                                        c.set_sensitive(false);
                                        child = c.next_sibling();
                                    }
                                    let busy_done = Rc::clone(&busy_fin);
                                    let coord_done = coord_fin.clone();
                                    let slot_done = slot_fin.clone();
                                    coord_fin.spawn_scoped(
                                        &rt_inner,
                                        async move {
                                            tokio::task::spawn_blocking(move || {
                                                set_cpu_governor_via_polkit(&gov_bg)
                                            })
                                            .await
                                            .map_err(|e| {
                                                SystemOpsError::CommandFailed(e.to_string())
                                            })?
                                        },
                                        move |res| {
                                            busy_done.set(false);
                                            match res {
                                                Ok(()) => {
                                                    let disp = localized_governor_label_for(
                                                        &gov_msg, has_epp, loc,
                                                    )
                                                    .unwrap_or(&gov_msg);
                                                    let msg = match loc {
                                                        UiLocale::ZhCn => {
                                                            format!("已应用 CPU 调频策略：{disp}")
                                                        }
                                                        UiLocale::EnUs => {
                                                            format!("Applied CPU governor: {disp}")
                                                        }
                                                    };
                                                    coord_done.toast(&msg);
                                                }
                                                Err(ref err) => {
                                                    let msg = format_polkit_outcome_err(
                                                        err,
                                                        "已取消 Polkit 授权，调频策略未变更。",
                                                        "Polkit authentication cancelled; governor unchanged.",
                                                        "设置 CPU 调频策略失败",
                                                        "Failed setting CPU governor",
                                                        loc,
                                                    );
                                                    coord_done.toast(&msg);
                                                }
                                            }
                                            if let Some(slot) = slot_done.upgrade()
                                                && let Some(ref f) = *slot.borrow()
                                            {
                                                f();
                                            }
                                        },
                                    );
                                },
                                || {},
                            );
                        });
                    }
                    g_flow.insert(&btn, -1);
                    if let Some(child) = g_flow.last_child() {
                        child.set_focusable(false);
                    }
                }
            }

            // Rebuild EPP pills when supported
            while let Some(child) = e_flow.first_child() {
                e_flow.remove(&child);
            }
            let effective_epp = effective_epp_for_ui(cpu).map(ToString::to_string);
            let epp_locked_perf = cpu.epp_locked_by_performance_governor;
            e_hint.set_visible(epp_locked_perf && has_epp);
            if cpu.available_epps.is_empty() {
                e_row.set_visible(false);
            } else {
                e_row.set_visible(true);
                for epp in &cpu.available_epps {
                    let is_active = effective_epp.as_deref() == Some(epp.as_str());
                    let will_switch_gov = epp_locked_perf && epp != "performance";
                    let btn = match localized_epp_label(epp, loc) {
                        Some(lbl) => make_pill_button(lbl, is_active),
                        None => {
                            let b = make_pill_button(epp, is_active);
                            b.add_css_class("nd-user-content");
                            b
                        }
                    };
                    if rt_c.read_only_mode {
                        btn.set_sensitive(false);
                        btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
                    } else if busy_cp.get() {
                        btn.set_sensitive(false);
                    } else {
                        let epp_owned = epp.clone();
                        let rt_run = rt_c.clone();
                        let coord_run = coord_c.clone();
                        let busy_flag = Rc::clone(&busy_cp);
                        let slot_w = ref_slot_w.clone();
                        let e_flow_lock = e_flow.clone();
                        btn.connect_clicked(move |clicked| {
                            if rt_run.read_only_mode || busy_flag.get() {
                                return;
                            }
                            if is_active {
                                coord_run.toast(tr(
                                    loc,
                                    "当前已处于该 EPP 档位。",
                                    "Already using this EPP policy.",
                                ));
                                return;
                            }
                            let disp_lbl =
                                localized_epp_label(&epp_owned, loc).unwrap_or(&epp_owned);
                            let body = match loc {
                                UiLocale::ZhCn => format!(
                                    "将通过 Polkit 管理员授权把 CPU EPP 能效偏好切换为“{disp_lbl}”。是否继续？"
                                ),
                                UiLocale::EnUs => format!(
                                    "Requests Polkit authorization to switch CPU EPP policy to \"{disp_lbl}\". Continue?"
                                ),
                            };
                            let epp_bg = epp_owned.clone();
                            let epp_msg = epp_owned.clone();
                            let rt_inner = rt_run.clone();
                            let coord_fin = coord_run.clone();
                            let busy_fin = Rc::clone(&busy_flag);
                            let slot_fin = slot_w.clone();
                            let e_lock = e_flow_lock.clone();
                            crate::domains::performance_gaming::confirm_suggested(
                                Some(clicked),
                                tr(loc, "切换 CPU EPP 能效策略？", "Switch CPU EPP Policy?"),
                                &body,
                                tr(loc, "授权切换", "Authorize & Switch"),
                                loc,
                                move || {
                                    busy_fin.set(true);
                                    let mut child = e_lock.first_child();
                                    while let Some(c) = child {
                                        c.set_sensitive(false);
                                        child = c.next_sibling();
                                    }
                                    let busy_done = Rc::clone(&busy_fin);
                                    let coord_done = coord_fin.clone();
                                    let slot_done = slot_fin.clone();
                                    coord_fin.spawn_scoped(
                                        &rt_inner,
                                        async move {
                                            tokio::task::spawn_blocking(move || {
                                                set_cpu_epp_via_polkit(&epp_bg)
                                            })
                                            .await
                                            .map_err(|e| {
                                                SystemOpsError::CommandFailed(e.to_string())
                                            })?
                                        },
                                        move |res| {
                                            busy_done.set(false);
                                            match res {
                                                Ok(()) => {
                                                    let disp = localized_epp_label(&epp_msg, loc)
                                                        .unwrap_or(&epp_msg);
                                                    let msg = match (loc, will_switch_gov) {
                                                        (UiLocale::ZhCn, true) => {
                                                            format!("已切换 EPP 能效偏好：{disp}（已自动切换为动态调频）")
                                                        }
                                                        (UiLocale::ZhCn, false) => {
                                                            format!("已切换 EPP 能效偏好：{disp}")
                                                        }
                                                        (UiLocale::EnUs, true) => {
                                                            format!("Applied CPU EPP: {disp} (switched to dynamic scaling)")
                                                        }
                                                        (UiLocale::EnUs, false) => {
                                                            format!("Applied CPU EPP: {disp}")
                                                        }
                                                    };
                                                    coord_done.toast(&msg);
                                                }
                                                Err(ref err) => {
                                                    let msg = format_polkit_outcome_err(
                                                        err,
                                                        "已取消 Polkit 授权，EPP 能效偏好未变更。",
                                                        "Polkit authentication cancelled; EPP unchanged.",
                                                        "设置 EPP 能效偏好失败",
                                                        "Failed setting CPU EPP",
                                                        loc,
                                                    );
                                                    coord_done.toast(&msg);
                                                }
                                            }
                                            if let Some(slot) = slot_done.upgrade()
                                                && let Some(ref f) = *slot.borrow()
                                            {
                                                f();
                                            }
                                        },
                                    );
                                },
                                || {},
                            );
                        });
                    }
                    e_flow.insert(&btn, -1);
                    if let Some(child) = e_flow.last_child() {
                        child.set_focusable(false);
                    }
                }
            }

            // Update Turbo Boost switch
            t_sync.set(true);
            let turbo_on = cpu.turbo_enabled.unwrap_or(false);
            t_sw.set_active(turbo_on);
            t_sw.set_state(turbo_on);
            t_sync.set(false);

            if !cpu.turbo_supported {
                t_sw.set_sensitive(false);
                t_lbl.set_text(tr(
                    loc,
                    "当前硬件或虚拟化环境未开放睿频控制",
                    "Turbo control unavailable on this CPU/VM",
                ));
            } else {
                t_sw.set_sensitive(!rt_c.read_only_mode && !busy_cp.get());
                t_lbl.set_text(if turbo_on {
                    tr(
                        loc,
                        "已开启睿频加速（高负载自动升频）",
                        "Turbo Boost enabled (dynamic boost active)",
                    )
                } else {
                    tr(
                        loc,
                        "已关闭睿频（锁定基准频率以控温静音）",
                        "Turbo Boost disabled (capped at base clock for cool acoustics)",
                    )
                });
            }

            if cpu.available_governors.is_empty()
                && cpu.available_epps.is_empty()
                && !cpu.turbo_supported
            {
                fb_lbl.set_text(tr(
                    loc,
                    "提示：虚拟机或部分固件受限处理器不暴露 cpufreq 调节接口，已安全降级为只读展示。",
                    "Note: this CPU or VM does not expose cpufreq controls; silicon tuning is safely disabled.",
                ));
                fb_row.set_visible(true);
            } else {
                fb_row.set_visible(false);
            }
        })
    };

    // Wire asynchronous probe refresher (disable button while in-flight & surface errors)
    let run_refresh: Rc<dyn Fn()> = {
        let rt_r = runtime.clone();
        let coord_r = coord.clone();
        let apply_fn = Rc::clone(&apply_snapshot);
        let btn_rf = btn_refresh.clone();
        let badge_rf = scx_badge;
        Rc::new(move || {
            btn_rf.set_sensitive(false);
            let btn_done = btn_rf.clone();
            let badge_done = badge_rf.clone();
            let apply_done = Rc::clone(&apply_fn);
            let coord_done = coord_r.clone();
            coord_r.spawn_scoped(
                &rt_r,
                async move {
                    tokio::task::spawn_blocking(probe_silicon_snapshot)
                        .await
                        .map_err(|e| e.to_string())
                },
                move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(ref snap) => apply_done(snap),
                        Err(err) => {
                            set_badge_state(
                                &badge_done,
                                BadgeKind::Warn,
                                tr(loc, "探测失败", "Probe Failed"),
                            );
                            badge_done.set_tooltip_text(Some(&err));
                            coord_done.toast(&match loc {
                                UiLocale::ZhCn => format!("探测调度器与处理器参数失败：{err}"),
                                UiLocale::EnUs => {
                                    format!("Failed probing sched_ext/CPU parameters: {err}")
                                }
                            });
                        }
                    }
                },
            );
        })
    };
    *refresh_slot.borrow_mut() = Some(Rc::clone(&run_refresh));
    {
        let slot_clear = Rc::clone(&refresh_slot);
        card.connect_destroy(move |_| {
            *slot_clear.borrow_mut() = None;
        });
    }

    {
        let rf = Rc::clone(&run_refresh);
        btn_refresh.connect_clicked(move |_| rf());
    }

    // Wire Turbo Boost Polkit switch with confirmation & clean revert
    {
        let rt_run = runtime.clone();
        let coord_run = coord.clone();
        let busy_cp = Rc::clone(&busy_cpu);
        let t_sync = Rc::clone(&turbo_syncing);
        let slot_w = refresh_slot_weak;

        turbo_switch.connect_state_set(move |sw, desired| {
            if t_sync.get() {
                return glib::Propagation::Proceed;
            }
            if rt_run.read_only_mode || busy_cp.get() {
                return glib::Propagation::Stop;
            }
            let heading = if desired {
                tr(loc, "开启处理器睿频加速？", "Enable CPU Turbo Boost?")
            } else {
                tr(loc, "关闭处理器睿频加速？", "Disable CPU Turbo Boost?")
            };
            let body = if desired {
                tr(
                    loc,
                    "将通过 Polkit 授权启用处理器动态睿频加速（高负载功耗与温度可能上升）。是否继续？",
                    "Requests Polkit authorization to enable dynamic CPU Turbo Boost. Continue?",
                )
            } else {
                tr(
                    loc,
                    "将通过 Polkit 授权限制处理器在基准频率运行以控温静音。是否继续？",
                    "Requests Polkit authorization to cap CPU at base clocks for cooler operation. Continue?",
                )
            };
            let sw_run = sw.clone();
            let sw_cancel = sw.clone();
            let sync_cancel = Rc::clone(&t_sync);
            let sync_fin = Rc::clone(&t_sync);
            let busy_fin = Rc::clone(&busy_cp);
            let rt_inner = rt_run.clone();
            let coord_fin = coord_run.clone();
            let slot_fin = slot_w.clone();

            crate::domains::performance_gaming::confirm_suggested(
                Some(sw),
                heading,
                body,
                tr(loc, "授权应用", "Authorize & Apply"),
                loc,
                move || {
                    busy_fin.set(true);
                    sw_run.set_sensitive(false);
                    let sw_done = sw_run.clone();
                    let sync_done = Rc::clone(&sync_fin);
                    let busy_done = Rc::clone(&busy_fin);
                    let coord_done = coord_fin.clone();
                    let slot_done = slot_fin.clone();

                    coord_fin.spawn_scoped(
                        &rt_inner,
                        async move {
                            tokio::task::spawn_blocking(move || set_cpu_turbo_via_polkit(desired))
                                .await
                                .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))?
                        },
                        move |res| {
                            busy_done.set(false);
                            // Leave sensitivity controlled by the subsequent `apply_snapshot` refresh.
                            match res {
                                Ok(()) => {
                                    sync_done.set(true);
                                    sw_done.set_active(desired);
                                    sw_done.set_state(desired);
                                    sync_done.set(false);
                                    coord_done.toast(if desired {
                                        tr(loc, "已开启处理器睿频加速。", "Enabled CPU Turbo Boost.")
                                    } else {
                                        tr(loc, "已关闭处理器睿频加速。", "Disabled CPU Turbo Boost.")
                                    });
                                }
                                Err(ref err) => {
                                    sync_done.set(true);
                                    sw_done.set_active(!desired);
                                    sw_done.set_state(!desired);
                                    sync_done.set(false);
                                    let msg = format_polkit_outcome_err(
                                        err,
                                        "已取消 Polkit 授权，睿频状态未变更。",
                                        "Polkit authentication cancelled; Turbo Boost unchanged.",
                                        "切换睿频加速失败",
                                        "Failed toggling Turbo Boost",
                                        loc,
                                    );
                                    coord_done.toast(&msg);
                                }
                            }
                            if let Some(slot) = slot_done.upgrade()
                                && let Some(ref f) = *slot.borrow()
                            {
                                f();
                            }
                        },
                    );
                },
                move || {
                    sync_cancel.set(true);
                    sw_cancel.set_active(!desired);
                    sw_cancel.set_state(!desired);
                    sync_cancel.set(false);
                },
            );
            glib::Propagation::Stop
        });
    }

    // Trigger non-blocking initial probe off the UI thread
    run_refresh();
}
