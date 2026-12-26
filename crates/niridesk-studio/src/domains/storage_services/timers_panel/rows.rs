//! Row list builder for Domain 7 `"services-timers"` with Run Now, Enable/Disable, Logs jump,
//! and Unit Definition Inspector actions.
//!
//! - **Owns**: [`TimerRowRenderCtx`] and [`populate_timer_rows`].
//! - **Does NOT own**: Card container/search/scope controls (`mod.rs`) or duration formatters
//!   (`formatters.rs`).
//! - **Lifecycle safety**: Downgrades button handles inside async `spawn_scoped` completion
//!   callbacks to prevent strong GTK reference cycles; sanitizes untrusted unit/schedule/error
//!   text for display while preserving raw unit names for backend RPC calls.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{SystemOpsError, SystemdTimerInfo, toggle_timer_enabled, trigger_timer_now};

use crate::domains::sanitize::is_bidi_or_invisible_format;
use crate::domains::{
    BadgeKind, DomainCoordinator, build_list, clear_box_children, confirm_destructive,
    configure_ellipsize, make_pill_button, set_badge_state, set_pointer,
};
use crate::i18n_helpers::localize_systemd_unit_label;
use crate::runtime::StudioRuntime;

use super::super::systemd_units::{build_unit_inspector_button, enablement_badge_spec};
use super::super::{LogJumpFn, RefreshWeakSlot};
use super::formatters::{
    MAX_TIMER_ERROR_CHARS, MAX_TIMER_UNIT_CHARS, format_timer_schedule_lines, sanitize_timer_text,
};

pub(super) struct TimerRowRenderCtx<'a> {
    pub rt: &'a StudioRuntime,
    pub coord: &'a DomainCoordinator,
    pub reload_slot: &'a RefreshWeakSlot,
    pub jump_to_logs: &'a LogJumpFn,
    pub locale: UiLocale,
}

/// Returns `true` when `activates` names a non-blank, visible systemd target unit.
pub(super) fn has_target_unit(activates: &str) -> bool {
    !activates.trim().is_empty()
        && activates
            .chars()
            .any(|c| !c.is_whitespace() && !c.is_control() && !is_bidi_or_invisible_format(c))
}

pub(super) fn populate_timer_rows(
    container: &gtk4::Box,
    timers: &[SystemdTimerInfo],
    ctx: TimerRowRenderCtx<'_>,
) {
    let TimerRowRenderCtx {
        rt,
        coord,
        reload_slot,
        jump_to_logs,
        locale,
    } = ctx;
    clear_box_children(container);

    if timers.is_empty() {
        let empty = gtk4::Label::new(Some(tr(
            locale,
            "当前作用域下没有匹配的 systemd 定时任务。",
            "No matching systemd timers found in this scope.",
        )));
        empty.add_css_class("nd-caption");
        empty.set_halign(gtk4::Align::Start);
        container.append(&empty);
        return;
    }

    const MAX_VISIBLE_TIMERS: usize = 40;
    let timers_list = build_list();
    for timer in timers.iter().take(MAX_VISIBLE_TIMERS) {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        row.add_css_class("nd-row");
        row.add_css_class("compact");

        let info_col = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
        info_col.set_hexpand(true);

        let hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let unit_raw_clean = sanitize_timer_text(&timer.unit, MAX_TIMER_UNIT_CHARS);
        let unit_disp = {
            let localized = localize_systemd_unit_label(&unit_raw_clean, locale);
            let cleaned = sanitize_timer_text(&localized, MAX_TIMER_UNIT_CHARS);
            if cleaned.is_empty() {
                tr(locale, "定时任务", "Timer").to_string()
            } else {
                cleaned
            }
        };
        let u_lbl = gtk4::Label::new(Some(&unit_disp));
        u_lbl.add_css_class("nd-row-title");
        u_lbl.add_css_class("nd-user-content");
        u_lbl.set_halign(gtk4::Align::Start);
        if !unit_raw_clean.is_empty() {
            u_lbl.set_tooltip_text(Some(&unit_raw_clean));
        }
        configure_ellipsize(&u_lbl, 28);
        hdr.append(&u_lbl);

        let state_badge = gtk4::Label::new(None);
        if timer.active_state == "active" {
            set_badge_state(&state_badge, BadgeKind::Ok, tr(locale, "监听中", "Active"));
        } else if timer.active_state == "failed" {
            set_badge_state(&state_badge, BadgeKind::Err, tr(locale, "失败", "Failed"));
        } else {
            set_badge_state(
                &state_badge,
                BadgeKind::Neutral,
                tr(locale, "未激活", "Inactive"),
            );
        }
        hdr.append(&state_badge);

        // Preserve `"unknown"` instead of collapsing it into `None` (which mislabels as `"Static"`).
        let raw_en = Some(timer.enabled_state.as_str());
        let (en_kind, en_txt, is_enabled_state, non_toggle_reason) =
            enablement_badge_spec(raw_en, true, locale);
        let enable_badge = gtk4::Label::new(None);
        set_badge_state(&enable_badge, en_kind, en_txt);
        hdr.append(&enable_badge);

        if timer.is_protected {
            let prot_badge = gtk4::Label::new(None);
            set_badge_state(
                &prot_badge,
                BadgeKind::Warn,
                tr(locale, "核心保护", "Protected"),
            );
            prot_badge.set_tooltip_text(Some(tr(
                locale,
                "系统安全与密钥同步关键定时器受保护，禁止关闭。",
                "Critical system security/keyring timer is protected against disabling.",
            )));
            hdr.append(&prot_badge);
        }

        let target_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let act_prefix = gtk4::Label::new(Some(tr(locale, "触发单元：", "Activates:")));
        act_prefix.add_css_class("nd-caption");
        let act_disp = {
            let cleaned = sanitize_timer_text(&timer.activates, MAX_TIMER_UNIT_CHARS);
            if cleaned.is_empty() {
                tr(locale, "未指定", "Unspecified").to_string()
            } else {
                cleaned
            }
        };
        let act_lbl = gtk4::Label::new(Some(&act_disp));
        act_lbl.add_css_class("nd-caption");
        act_lbl.add_css_class("nd-user-content");
        act_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&act_lbl, 34);
        target_line.append(&act_prefix);
        target_line.append(&act_lbl);

        let (next_txt, last_txt) = format_timer_schedule_lines(timer, locale);
        let sched_lbl = gtk4::Label::new(Some(&format!("{next_txt} · {last_txt}")));
        sched_lbl.add_css_class("nd-caption");
        sched_lbl.add_css_class("nd-user-content");
        sched_lbl.set_halign(gtk4::Align::Start);
        sched_lbl.set_xalign(0.0);
        sched_lbl.set_wrap(true);

        info_col.append(&hdr);
        info_col.append(&target_line);
        info_col.append(&sched_lbl);
        row.append(&info_col);

        let actions_strip = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        actions_strip.set_valign(gtk4::Align::Center);

        // 1. Run Now button (`trigger_timer_now(scope, activates)`)
        let run_btn = gtk4::Button::with_label(tr(locale, "立即运行", "Run Now"));
        run_btn.add_css_class("nd-pill-btn");
        set_pointer(&run_btn);
        if rt.read_only_mode {
            run_btn.set_sensitive(false);
            run_btn.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
        } else if !has_target_unit(&timer.activates) {
            run_btn.set_sensitive(false);
        } else {
            run_btn.set_tooltip_text(Some(if timer.scope.is_user() {
                tr(
                    locale,
                    "立即手动触发执行该定时器关联的用户任务",
                    "Trigger the target user service immediately",
                )
            } else {
                tr(
                    locale,
                    "通过 Polkit 鉴权立即手动运行该系统定时任务",
                    "Trigger this system scheduled task immediately via Polkit",
                )
            }));
            let scope = timer.scope;
            let act_label = act_disp;
            let rt_c = rt.clone();
            let coord_c = coord.clone();
            let slot_c = reload_slot.clone();

            let do_trigger: Rc<dyn Fn(Option<gtk4::Button>)> = {
                let act_unit = timer.activates.clone();
                let act_lbl = act_label.clone();
                Rc::new(move |btn_opt: Option<gtk4::Button>| {
                    if let Some(btn_w) = &btn_opt {
                        btn_w.set_sensitive(false);
                    }
                    let u_async = act_unit.clone();
                    let u_disp = act_lbl.clone();
                    let btn_done_w = btn_opt.as_ref().map(ObjectExt::downgrade);
                    let coord_done = coord_c.clone();
                    let slot_done = slot_c.clone();
                    coord_c.spawn_scoped(
                        &rt_c,
                        async move {
                            trigger_timer_now(scope, &u_async).await.map_err(|e| {
                                (matches!(e, SystemOpsError::PermissionDenied(_)), e.to_string())
                            })
                        },
                        move |res| {
                            if let Some(btn_done) =
                                btn_done_w.as_ref().and_then(glib::WeakRef::upgrade)
                            {
                                btn_done.set_sensitive(true);
                            }
                            match res {
                                Ok(()) => {
                                    coord_done.toast(&match locale {
                                        UiLocale::ZhCn => format!("已触发执行：{u_disp}"),
                                        UiLocale::EnUs => format!("Triggered {u_disp}"),
                                    });
                                    if let Some(f) = slot_done
                                        .upgrade()
                                        .and_then(|s| s.borrow().clone())
                                    {
                                        f();
                                    }
                                }
                                Err((true, _)) => {
                                    coord_done.toast(tr(
                                        locale,
                                        "已取消管理员鉴权，未触发定时任务。",
                                        "Polkit authorization cancelled; task not triggered.",
                                    ));
                                }
                                Err((false, err)) => {
                                    let err_clean = sanitize_timer_text(&err, MAX_TIMER_ERROR_CHARS);
                                    let err_disp = if err_clean.is_empty() {
                                        tr(locale, "未知错误", "Unknown error")
                                    } else {
                                        err_clean.as_str()
                                    };
                                    coord_done.toast(&match locale {
                                        UiLocale::ZhCn => format!("触发定时任务失败：{err_disp}"),
                                        UiLocale::EnUs => format!("Failed triggering task: {err_disp}"),
                                    });
                                }
                            }
                        },
                    );
                })
            };

            run_btn.connect_clicked(move |btn| {
                if scope.is_user() {
                    do_trigger(Some(btn.clone()));
                } else {
                    let btn_w = btn.downgrade();
                    let trig = Rc::clone(&do_trigger);
                    let heading = match locale {
                        UiLocale::ZhCn => format!("立即运行 {act_label}？"),
                        UiLocale::EnUs => format!("Run {act_label} Now?"),
                    };
                    confirm_destructive(
                        Some(btn),
                        &heading,
                        tr(
                            locale,
                            "系统级定时任务将通过 Polkit 请求管理员鉴权并立即开始执行。",
                            "Running a system scheduled task immediately requests Polkit administrator authentication.",
                        ),
                        tr(locale, "鉴权并运行", "Authorize & Run"),
                        move || trig(btn_w.upgrade()),
                    );
                }
            });
        }
        actions_strip.append(&run_btn);

        // 2. Enable / Disable Timer button (`toggle_timer_enabled(scope, unit, want)`)
        let want_enable = !is_enabled_state;
        let toggle_btn = gtk4::Button::with_label(if want_enable {
            tr(locale, "启用", "Enable")
        } else {
            tr(locale, "禁用", "Disable")
        });
        if !want_enable {
            toggle_btn.add_css_class("nd-action-danger");
        } else {
            toggle_btn.add_css_class("nd-pill-btn");
        }
        set_pointer(&toggle_btn);

        let can_toggle_state = matches!(
            raw_en,
            Some("enabled" | "enabled-runtime" | "disabled")
        );
        if rt.read_only_mode {
            toggle_btn.set_sensitive(false);
            toggle_btn.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
        } else if timer.is_protected && !want_enable {
            toggle_btn.set_sensitive(false);
            toggle_btn.set_tooltip_text(Some(tr(
                locale,
                "关键系统安全定时器受保护，禁止关闭。",
                "Critical system timer is protected against disabling.",
            )));
        } else if !can_toggle_state {
            toggle_btn.set_sensitive(false);
            if let Some(reason) = non_toggle_reason {
                toggle_btn.set_tooltip_text(Some(reason));
            }
        } else {
            let scope = timer.scope;
            let unit_label = unit_disp;
            let rt_c = rt.clone();
            let coord_c = coord.clone();
            let slot_c = reload_slot.clone();

            let do_toggle: Rc<dyn Fn(Option<gtk4::Button>)> = {
                let u_name = timer.unit.clone();
                let u_lbl_c = unit_label.clone();
                Rc::new(move |btn_opt: Option<gtk4::Button>| {
                    if let Some(btn_w) = &btn_opt {
                        btn_w.set_sensitive(false);
                    }
                    let u_async = u_name.clone();
                    let u_disp = u_lbl_c.clone();
                    let btn_done_w = btn_opt.as_ref().map(ObjectExt::downgrade);
                    let coord_done = coord_c.clone();
                    let slot_done = slot_c.clone();
                    coord_c.spawn_scoped(
                        &rt_c,
                        async move {
                            toggle_timer_enabled(scope, &u_async, want_enable)
                                .await
                                .map_err(|e| {
                                    (
                                        matches!(e, SystemOpsError::PermissionDenied(_)),
                                        e.to_string(),
                                    )
                                })
                        },
                        move |res| {
                            if let Some(btn_done) =
                                btn_done_w.as_ref().and_then(glib::WeakRef::upgrade)
                            {
                                btn_done.set_sensitive(true);
                            }
                            match res {
                                Ok(()) => {
                                    coord_done.toast(&match (want_enable, locale) {
                                        (true, UiLocale::ZhCn) => format!("已启用定时器：{u_disp}"),
                                        (false, UiLocale::ZhCn) => format!("已禁用定时器：{u_disp}"),
                                        (true, UiLocale::EnUs) => format!("Enabled timer {u_disp}"),
                                        (false, UiLocale::EnUs) => format!("Disabled timer {u_disp}"),
                                    });
                                    if let Some(f) = slot_done
                                        .upgrade()
                                        .and_then(|s| s.borrow().clone())
                                    {
                                        f();
                                    }
                                }
                                Err((true, _)) => {
                                    coord_done.toast(tr(
                                        locale,
                                        "已取消管理员鉴权，定时器状态未更改。",
                                        "Polkit authorization cancelled; timer unchanged.",
                                    ));
                                }
                                Err((false, err)) => {
                                    let err_clean = sanitize_timer_text(&err, MAX_TIMER_ERROR_CHARS);
                                    let err_disp = if err_clean.is_empty() {
                                        tr(locale, "未知错误", "Unknown error")
                                    } else {
                                        err_clean.as_str()
                                    };
                                    coord_done.toast(&match locale {
                                        UiLocale::ZhCn => format!("切换定时器失败：{err_disp}"),
                                        UiLocale::EnUs => format!("Failed toggling timer: {err_disp}"),
                                    });
                                }
                            }
                        },
                    );
                })
            };

            toggle_btn.connect_clicked(move |btn| {
                if scope.is_user() && want_enable {
                    do_toggle(Some(btn.clone()));
                } else {
                    let btn_w = btn.downgrade();
                    let tog = Rc::clone(&do_toggle);
                    let heading = match (want_enable, locale) {
                        (true, UiLocale::ZhCn) => format!("启用定时器 {unit_label}？"),
                        (false, UiLocale::ZhCn) => format!("禁用定时器 {unit_label}？"),
                        (true, UiLocale::EnUs) => format!("Enable Timer {unit_label}?"),
                        (false, UiLocale::EnUs) => format!("Disable Timer {unit_label}?"),
                    };
                    let body = if scope.is_user() {
                        tr(
                            locale,
                            "禁用用户定时器后，对应后台自动任务将不再按计划运行。",
                            "Disabling this user timer stops its scheduled background execution.",
                        )
                    } else {
                        tr(
                            locale,
                            "修改系统级定时器启用状态将通过 Polkit 请求管理员鉴权。",
                            "Modifying system timer activation requires Polkit administrator authentication.",
                        )
                    };
                    let accept = if want_enable {
                        tr(locale, "启用定时器", "Enable Timer")
                    } else {
                        tr(locale, "禁用定时器", "Disable Timer")
                    };
                    confirm_destructive(Some(btn), &heading, body, accept, move || {
                        tog(btn_w.upgrade())
                    });
                }
            });
        }
        actions_strip.append(&toggle_btn);

        // 3. Jump to Logs button
        let logs_target = if has_target_unit(&timer.activates) {
            timer.activates.clone()
        } else {
            timer.unit.clone()
        };
        let logs_btn = make_pill_button(tr(locale, "日志", "Logs"), false);
        logs_btn.set_tooltip_text(Some(tr(
            locale,
            "查看该定时任务关联服务的日志输出",
            "Inspect live journal logs for this timer's target unit",
        )));
        {
            let u = logs_target;
            let u_scope = timer.scope.is_user();
            let jump_c = Rc::clone(jump_to_logs);
            logs_btn.connect_clicked(move |_| jump_c(&u, u_scope));
        }
        actions_strip.append(&logs_btn);

        // 4. Unit Definition Inspector
        let def_btn = build_unit_inspector_button(
            &timer.unit,
            timer.scope.is_user(),
            rt,
            coord,
            tr(locale, "定义", "Unit"),
            locale,
        );
        actions_strip.append(&def_btn);

        row.append(&actions_strip);
        timers_list.append(&row);
    }
    container.append(&timers_list);

    if timers.len() > MAX_VISIBLE_TIMERS {
        let extra = timers.len() - MAX_VISIBLE_TIMERS;
        let more_lbl = gtk4::Label::new(Some(&match locale {
            UiLocale::ZhCn => {
                format!("已显示前 {MAX_VISIBLE_TIMERS} 个定时任务，另有 {extra} 项未展开，请使用上方搜索缩小范围。")
            }
            UiLocale::EnUs => {
                format!("Showing first {MAX_VISIBLE_TIMERS} timers (+{extra} more). Filter above to narrow results.")
            }
        }));
        more_lbl.add_css_class("nd-caption");
        more_lbl.set_halign(gtk4::Align::Start);
        more_lbl.set_xalign(0.0);
        more_lbl.set_wrap(true);
        container.append(&more_lbl);
    }
}
