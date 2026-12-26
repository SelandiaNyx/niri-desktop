//! Live snapshot syncing, Governor/EPP pill rebuilds, async probe refresh slot, and Turbo Boost
//! Polkit switch wiring for Card `"perf-scx-silicon"`.
//!
//! Decomposed into cohesive submodules:
//! - `weak_widgets`: `WeakSiliconWidgets` / `LiveSiliconWidgets` and clock formatter.
//! - `cpu_pills`: Governor & EPP pill rebuilders with weak `FlowBox` references.
//! - `turbo_wire`: Turbo Boost Polkit switch with weak widget captures and guaranteed sensitivity recovery.
//! - `tests`: Sysfs token sanitization and clock badge unit tests.
//!
//! - **Lifecycle invariant**: `apply_snapshot` and `run_refresh` hold zero strong GTK widget refs,
//!   and `card.connect_destroy` clears `refresh_slot` to break all `Rc` cycles.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::ScxSchedulerChoice;

use super::formatters::{
    MAX_TOAST_ERR_CHARS, SiliconSnapshot, format_scx_ops_short, probe_silicon_snapshot,
    sanitize_display_text_bounded, sanitize_sysfs_display_token, scx_full_tooltip,
};
use super::scx_card_widgets::SiliconCardWidgets;
use crate::domains::{BadgeKind, DomainCoordinator, set_badge_state};
use crate::runtime::StudioRuntime;

mod cpu_pills;
mod turbo_wire;
mod weak_widgets;

#[cfg(test)]
mod tests;

use weak_widgets::{WeakSiliconWidgets, format_cpu_freq_badge};

pub(super) fn attach_silicon_refresh(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    w: SiliconCardWidgets,
    loc: UiLocale,
) {
    let weak = WeakSiliconWidgets::from_widgets(&w);
    let card = w.card;
    let btn_refresh = w.btn_refresh;
    let turbo_switch = w.turbo_switch;
    let busy_scx = w.busy_scx;
    let busy_cpu = w.busy_cpu;
    let current_scx_choice = w.current_scx_choice;
    let turbo_syncing = w.turbo_syncing;
    let refresh_slot = w.refresh_slot;
    let refresh_slot_weak = w.refresh_slot_weak;
    let refresh_gen = Rc::new(Cell::new(0_u64));

    let apply_snapshot: Rc<dyn Fn(&SiliconSnapshot)> = {
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let weak_c = weak.clone();
        let busy_s = Rc::clone(&busy_scx);
        let cur_scx = Rc::clone(&current_scx_choice);
        let t_sync = Rc::clone(&turbo_syncing);
        let busy_cp = Rc::clone(&busy_cpu);
        let ref_slot_w = refresh_slot_weak.clone();

        Rc::new(move |snap: &SiliconSnapshot| {
            let Some(ui) = weak_c.upgrade() else {
                return;
            };

            // 1. Update `sched_ext` section
            let scx = &snap.scx;
            cur_scx.set(scx.active_choice);
            if !scx.kernel_supported {
                set_badge_state(
                    &ui.scx_badge,
                    BadgeKind::Warn,
                    tr(loc, "内核不支持 sched_ext", "sched_ext Unsupported"),
                );
            } else if scx.state == "enabled" && scx.active_choice != ScxSchedulerChoice::DefaultEevdf
            {
                set_badge_state(
                    &ui.scx_badge,
                    BadgeKind::Ok,
                    tr(loc, "sched_ext 运行中", "sched_ext Active"),
                );
            } else {
                set_badge_state(
                    &ui.scx_badge,
                    BadgeKind::Accent,
                    tr(loc, "EEVDF 原生调度", "EEVDF Built-In"),
                );
            }

            if scx.scx_service_enabled {
                set_badge_state(
                    &ui.scx_service_badge,
                    BadgeKind::Ok,
                    tr(loc, "scx.service 已自启", "scx.service Enabled"),
                );
            } else {
                set_badge_state(
                    &ui.scx_service_badge,
                    BadgeKind::Neutral,
                    tr(loc, "scx.service 未自启", "scx.service Inactive"),
                );
            }

            if let Some(ref ops) = scx.active_ops
                && !ops.trim().is_empty()
            {
                let raw = sanitize_sysfs_display_token(ops);
                if raw.is_empty() {
                    ui.scx_ops_badge.set_visible(false);
                } else {
                    let compact = format_scx_ops_short(&raw);
                    ui.scx_ops_badge.set_text(&compact);
                    ui.scx_ops_badge.set_tooltip_text(Some(&raw));
                    ui.scx_ops_badge.set_visible(true);
                }
            } else {
                ui.scx_ops_badge.set_visible(false);
            }

            let mut missing_any_scx = false;
            ui.scx_seg.set_active(scx.active_choice);
            for choice in ScxSchedulerChoice::ALL {
                let installed = scx.installed_schedulers.contains(&choice);
                let usable = choice == ScxSchedulerChoice::DefaultEevdf
                    || (scx.kernel_supported && installed);
                if choice != ScxSchedulerChoice::DefaultEevdf && !installed {
                    missing_any_scx = true;
                }
                if rt_c.read_only_mode {
                    ui.scx_seg.set_option_sensitive(choice, false);
                    ui.scx_seg.set_option_tooltip(
                        choice,
                        Some(tr(loc, "只读预览模式", "Read-only preview")),
                    );
                } else if busy_s.get() {
                    ui.scx_seg.set_option_sensitive(choice, false);
                } else if !usable {
                    ui.scx_seg.set_option_sensitive(choice, false);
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
                    ui.scx_seg.set_option_tooltip(choice, Some(tip));
                } else {
                    ui.scx_seg.set_option_sensitive(choice, true);
                    let full_tip = scx_full_tooltip(choice, loc);
                    ui.scx_seg.set_option_tooltip(choice, Some(&full_tip));
                }
            }
            let desc_txt = scx.active_choice.desc(loc.is_zh());
            ui.scx_desc_lbl.set_text(desc_txt);
            ui.scx_desc_lbl.set_tooltip_text(Some(desc_txt));

            if !scx.kernel_supported {
                ui.scx_hint_lbl.set_text(tr(
                    loc,
                    "当前运行内核未启用 sched_ext，系统保持原生 EEVDF 调度。",
                    "Active kernel lacks sched_ext; keeping built-in EEVDF scheduler.",
                ));
                ui.scx_install_btn.set_visible(false);
                ui.scx_hint_row.set_visible(true);
            } else if missing_any_scx {
                ui.scx_hint_lbl.set_text(tr(
                    loc,
                    "灰色选项表示对应二进制未安装；安装 Arch 官方 scx-scheds 软件包即可解锁全部调度器。",
                    "Disabled pills are not installed locally; install the Arch scx-scheds package to unlock all schedulers.",
                ));
                ui.scx_install_btn.set_visible(true);
                ui.scx_hint_row.set_visible(true);
            } else {
                ui.scx_hint_row.set_visible(false);
            }

            // 2. Update CPU Silicon section
            let cpu = &snap.cpu;
            let driver_clean = snap
                .scaling_driver
                .as_deref()
                .map(sanitize_sysfs_display_token)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| tr(loc, "通用内核", "generic").to_string());
            ui.cpu_driver_badge.set_text(&driver_clean);

            let model_disp = if weak_c.init_cpu_model.is_empty() {
                driver_clean.clone()
            } else {
                sanitize_sysfs_display_token(&format!("{} · {driver_clean}", weak_c.init_cpu_model))
            };
            ui.cpu_model_val.set_text(&model_disp);
            ui.cpu_freq_badge.set_text(&format_cpu_freq_badge(
                cpu.cur_avg_mhz,
                cpu.min_mhz,
                cpu.max_mhz,
                loc,
            ));

            cpu_pills::rebuild_governor_pills(
                &rt_c,
                &coord_c,
                &ui.gov_row,
                &ui.gov_flow,
                cpu,
                &busy_cp,
                &ref_slot_w,
                loc,
            );
            cpu_pills::rebuild_epp_pills(
                &rt_c,
                &coord_c,
                &ui.epp_row,
                &ui.epp_flow,
                &ui.epp_hint_row,
                cpu,
                &busy_cp,
                &ref_slot_w,
                loc,
            );

            // Update Turbo Boost switch
            t_sync.set(true);
            let turbo_on = cpu.turbo_enabled.unwrap_or(false);
            ui.turbo_switch.set_active(turbo_on);
            ui.turbo_switch.set_state(turbo_on);
            t_sync.set(false);

            if !cpu.turbo_supported {
                ui.turbo_switch.set_sensitive(false);
                ui.turbo_state_lbl.set_text(tr(
                    loc,
                    "当前硬件或虚拟化环境未开放睿频控制",
                    "Turbo control unavailable on this CPU/VM",
                ));
            } else {
                ui.turbo_switch
                    .set_sensitive(!rt_c.read_only_mode && !busy_cp.get());
                ui.turbo_state_lbl.set_text(if turbo_on {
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
                ui.cpu_fallback_lbl.set_text(tr(
                    loc,
                    "提示：虚拟机或部分固件受限处理器不暴露 cpufreq 调节接口，已安全降级为只读展示。",
                    "Note: this CPU or VM does not expose cpufreq controls; silicon tuning is safely disabled.",
                ));
                ui.cpu_fallback_row.set_visible(true);
            } else {
                ui.cpu_fallback_row.set_visible(false);
            }
        })
    };

    // Wire asynchronous probe refresher (weak widget refs + monotonic generation guard)
    let run_refresh: Rc<dyn Fn()> = {
        let rt_r = runtime.clone();
        let coord_r = coord.clone();
        let apply_fn = Rc::clone(&apply_snapshot);
        let btn_rf_w = btn_refresh.downgrade();
        let badge_rf_w = weak.scx_badge.clone();
        let gen_ctr = Rc::clone(&refresh_gen);
        Rc::new(move || {
            let ticket = gen_ctr.get().wrapping_add(1);
            gen_ctr.set(ticket);
            if let Some(btn_rf) = btn_rf_w.upgrade() {
                btn_rf.set_sensitive(false);
            }
            let btn_done_w = btn_rf_w.clone();
            let badge_done_w = badge_rf_w.clone();
            let apply_done = Rc::clone(&apply_fn);
            let coord_done = coord_r.clone();
            let gen_done = Rc::clone(&gen_ctr);
            coord_r.spawn_scoped(
                &rt_r,
                async move {
                    tokio::task::spawn_blocking(probe_silicon_snapshot)
                        .await
                        .map_err(|e| e.to_string())
                },
                move |res| {
                    if gen_done.get() != ticket {
                        return;
                    }
                    if let Some(btn_done) = btn_done_w.upgrade() {
                        btn_done.set_sensitive(true);
                    }
                    match res {
                        Ok(ref snap) => apply_done(snap),
                        Err(err) => {
                            let detail = sanitize_display_text_bounded(&err, MAX_TOAST_ERR_CHARS);
                            if let Some(badge_done) = badge_done_w.upgrade() {
                                set_badge_state(
                                    &badge_done,
                                    BadgeKind::Warn,
                                    tr(loc, "探测失败", "Probe Failed"),
                                );
                                badge_done.set_tooltip_text(if detail.is_empty() {
                                    None
                                } else {
                                    Some(&detail)
                                });
                            }
                            let prefix = tr(
                                loc,
                                "探测调度器与处理器参数失败",
                                "Failed probing sched_ext/CPU parameters",
                            );
                            let msg = if detail.is_empty() {
                                prefix.to_string()
                            } else {
                                match loc {
                                    UiLocale::ZhCn => format!("{prefix}：{detail}"),
                                    UiLocale::EnUs => format!("{prefix}: {detail}"),
                                }
                            };
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        })
    };

    *refresh_slot.borrow_mut() = Some(Rc::clone(&run_refresh));
    {
        let slot_clear = Rc::clone(&refresh_slot);
        let gen_invalidate = Rc::clone(&refresh_gen);
        card.connect_destroy(move |_| {
            gen_invalidate.set(gen_invalidate.get().wrapping_add(1));
            *slot_clear.borrow_mut() = None;
        });
    }

    {
        let rf = Rc::clone(&run_refresh);
        btn_refresh.connect_clicked(move |_| rf());
    }

    turbo_wire::wire_turbo_switch(
        runtime,
        coord,
        &turbo_switch,
        busy_cpu,
        turbo_syncing,
        refresh_slot_weak,
        loc,
    );

    // Trigger non-blocking initial probe off the UI thread
    run_refresh();
}
