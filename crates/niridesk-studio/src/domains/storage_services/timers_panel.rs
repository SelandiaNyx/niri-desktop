//! Domain 7 Submodule — Systemd Timers & Scheduled Tasks Panel (`"services-timers"` inside
//! `"services"` sub-tab):
//!
//! - **Owns**:
//!   1. User (`--user`) and System-wide (`pkexec`) systemd `.timer` scheduled task governance powered
//!      by `niridesk_sys::timers_smart::{list_systemd_timers, toggle_timer_enabled, trigger_timer_now}`.
//!   2. Live display of target activation unit (`activates`), next elapse + remaining countdown,
//!      last trigger + elapsed time, active/enabled badges, and critical system timer protection.
//!   3. Direct actions per timer: **Run Now** (`trigger_timer_now`), **Enable / Disable**
//!      (`toggle_timer_enabled`), **Logs** jump to `services-journal`, and **Unit** definition
//!      inspection (`build_unit_inspector_button`).
//! - **Does NOT own**: `.service` lifecycle management (`systemd_units.rs`), `systemd-analyze` boot
//!   profiler (`systemd_units.rs`), or `systemctl`/`pkexec` execution (`niridesk_sys::timers_smart`).
//! - **Fault-isolation & safety boundaries**: Protected core system timers block accidental disable;
//!   all system-scope mutations require `confirm_destructive` + Polkit authorization and strictly honor
//!   `runtime.read_only_mode`; every dynamic unit/timestamp label uses `"nd-user-content"`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    SystemOpsError, SystemdTimerInfo, TimerScope, list_systemd_timers, toggle_timer_enabled,
    trigger_timer_now,
};

use crate::domains::{
    BadgeKind, DomainCoordinator, build_list, build_section_card, clear_box_children,
    confirm_destructive, configure_ellipsize, make_pill_button, set_badge_state, set_pill_active,
    set_pointer,
};
use crate::i18n_helpers::localize_systemd_unit_label;
use crate::runtime::StudioRuntime;

use super::systemd_units::{build_unit_inspector_button, enablement_badge_spec};
use super::{LogJumpFn, RefreshSlot, RefreshWeakSlot};

/// Build `"services-timers"` (User + System systemd timers & scheduled tasks card).
pub(super) fn build_timers_panel_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    jump_to_unit_logs: &LogJumpFn,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "systemd 定时任务与计划调度",
            "Systemd Timers & Scheduled Tasks",
        ),
        Some(tr(
            loc,
            "查看用户与系统级定时器的下次运行时间、上次触发记录与自启状态，支持安全启停与立即运行。",
            "Inspect user and system systemd timers with next and last trigger schedules, toggle boot activation, or run tasks immediately.",
        )),
    );

    // Default to System scope so scheduled Arch maintenance timers (`paccache`, `fstrim`, `snapper`,
    // `man-db`, `fwupd-refresh`) are visible immediately while keeping User timers one click away.
    let scope_state = Rc::new(Cell::new(TimerScope::System));
    let btn_sys = make_pill_button(tr(loc, "系统级定时器", "System Timers"), true);
    let btn_user = make_pill_button(tr(loc, "用户定时器", "User Timers"), false);

    let count_badge = gtk4::Label::new(Some(tr(loc, "加载中…", "Loading...")));
    count_badge.add_css_class("nd-badge");
    count_badge.add_css_class("nd-tabular");

    let refresh_btn = gtk4::Button::with_label(tr(loc, "刷新任务", "Refresh"));
    refresh_btn.add_css_class("nd-pill-btn");
    set_pointer(&refresh_btn);

    actions.append(&count_badge);
    actions.append(&btn_sys);
    actions.append(&btn_user);
    actions.append(&refresh_btn);

    let search_entry = gtk4::SearchEntry::builder()
        .placeholder_text(tr(
            loc,
            "搜索定时器或关联服务名称（例如 snapper-cleanup.timer、fstrim.timer、paccache.timer）…",
            "Filter timer or target service units (e.g. snapper-cleanup.timer, paccache.timer, fstrim.timer)...",
        ))
        .hexpand(true)
        .build();
    search_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "搜索定时器或关联服务名称",
        "Filter systemd timers",
    ))]);
    body.append(&search_entry);

    let scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(200)
        .max_content_height(320)
        .hexpand(true)
        .build();
    scroll.add_css_class("nd-code-scroll");

    let list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    list_box.set_margin_top(6);
    list_box.set_margin_bottom(6);
    list_box.set_margin_start(6);
    list_box.set_margin_end(6);
    let init_lbl = gtk4::Label::new(Some(tr(
        loc,
        "正在后台读取 systemd 定时任务列表…",
        "Loading systemd timer schedules in the background...",
    )));
    init_lbl.add_css_class("nd-caption");
    init_lbl.set_halign(gtk4::Align::Start);
    list_box.append(&init_lbl);

    scroll.set_child(Some(&list_box));
    body.append(&scroll);

    let cached_timers: Rc<RefCell<Vec<SystemdTimerInfo>>> = Rc::new(RefCell::new(Vec::new()));
    let reload_slot: RefreshSlot = Rc::new(RefCell::new(None));
    let reload_slot_weak: RefreshWeakSlot = Rc::downgrade(&reload_slot);

    let render_filtered: Rc<dyn Fn()> = {
        let timers_ref = Rc::clone(&cached_timers);
        let search_w = search_entry.clone();
        let list_w = list_box.clone();
        let badge_w = count_badge.clone();
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let slot_w = reload_slot_weak;
        let jump_c = Rc::clone(jump_to_unit_logs);
        Rc::new(move || {
            let kw = search_w.text().trim().to_ascii_lowercase();
            let all = timers_ref.borrow();
            let filtered: Vec<SystemdTimerInfo> = all
                .iter()
                .filter(|t| {
                    kw.is_empty()
                        || t.unit.to_ascii_lowercase().contains(&kw)
                        || t.activates.to_ascii_lowercase().contains(&kw)
                        || t.description.to_ascii_lowercase().contains(&kw)
                })
                .cloned()
                .collect();
            badge_w.set_text(&format_timer_count_badge(filtered.len(), loc));
            populate_timer_rows(
                &list_w,
                &filtered,
                &rt_c,
                &coord_c,
                &slot_w,
                &jump_c,
                loc,
            );
        })
    };

    let fetch_seq = Rc::new(Cell::new(0_u64));
    let reload_timers: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let scope_ref = Rc::clone(&scope_state);
        let seq_ref = Rc::clone(&fetch_seq);
        let timers_ref = Rc::clone(&cached_timers);
        let render_fn = Rc::clone(&render_filtered);
        let btn_rf = refresh_btn.clone();
        Rc::new(move || {
            let scope = scope_ref.get();
            let seq = seq_ref.get().wrapping_add(1);
            seq_ref.set(seq);
            btn_rf.set_sensitive(false);
            let btn_done = btn_rf.clone();
            let seq_check = Rc::clone(&seq_ref);
            let timers_done = Rc::clone(&timers_ref);
            let render_done = Rc::clone(&render_fn);
            coord_c.spawn_scoped(&rt, list_systemd_timers(scope), move |timers| {
                if seq_check.get() != seq {
                    return;
                }
                btn_done.set_sensitive(true);
                *timers_done.borrow_mut() = timers;
                render_done();
            });
        })
    };
    *reload_slot.borrow_mut() = Some(Rc::clone(&reload_timers));
    {
        let slot_clear = Rc::clone(&reload_slot);
        card.connect_destroy(move |_| {
            *slot_clear.borrow_mut() = None;
        });
    }
    reload_timers();

    {
        let scope_ref = Rc::clone(&scope_state);
        let b_s = btn_sys.clone();
        let b_u = btn_user.clone();
        let rel = Rc::clone(&reload_timers);
        btn_sys.connect_clicked(move |_| {
            scope_ref.set(TimerScope::System);
            set_pill_active(&b_s, true);
            set_pill_active(&b_u, false);
            rel();
        });
    }
    {
        let scope_ref = Rc::clone(&scope_state);
        let b_s = btn_sys;
        let b_u = btn_user.clone();
        let rel = Rc::clone(&reload_timers);
        btn_user.connect_clicked(move |_| {
            scope_ref.set(TimerScope::User);
            set_pill_active(&b_s, false);
            set_pill_active(&b_u, true);
            rel();
        });
    }
    {
        let rel = Rc::clone(&reload_timers);
        refresh_btn.connect_clicked(move |_| rel());
    }
    {
        let render_weak = Rc::downgrade(&render_filtered);
        let search_seq = Rc::new(Cell::new(0_u64));
        search_entry.connect_search_changed(move |_| {
            let seq = search_seq.get().wrapping_add(1);
            search_seq.set(seq);
            let seq_check = Rc::clone(&search_seq);
            let r_w = render_weak.clone();
            glib::timeout_add_local_once(Duration::from_millis(120), move || {
                if seq_check.get() == seq
                    && let Some(r) = r_w.upgrade()
                {
                    r();
                }
            });
        });
    }

    card
}

fn format_timer_count_badge(count: usize, locale: UiLocale) -> String {
    match locale {
        UiLocale::ZhCn => format!("{count} 个定时任务"),
        UiLocale::EnUs => format!("{count} Timers"),
    }
}

fn format_timer_duration_localized(usec: u64, locale: UiLocale) -> String {
    let total_secs = usec / 1_000_000;
    if total_secs == 0 {
        return match locale {
            UiLocale::ZhCn => "不足 1秒".to_string(),
            UiLocale::EnUs => "<1s".to_string(),
        };
    }
    if total_secs < 60 {
        return match locale {
            UiLocale::ZhCn => format!("{total_secs}秒"),
            UiLocale::EnUs => format!("{total_secs}s"),
        };
    }
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    if mins < 60 {
        return match (locale, secs > 0) {
            (UiLocale::ZhCn, true) => format!("{mins}分 {secs}秒"),
            (UiLocale::ZhCn, false) => format!("{mins}分钟"),
            (UiLocale::EnUs, true) => format!("{mins}m {secs}s"),
            (UiLocale::EnUs, false) => format!("{mins}m"),
        };
    }
    let hours = mins / 60;
    let rem_mins = mins % 60;
    if hours < 24 {
        return match (locale, rem_mins > 0) {
            (UiLocale::ZhCn, true) => format!("{hours}小时 {rem_mins}分"),
            (UiLocale::ZhCn, false) => format!("{hours}小时"),
            (UiLocale::EnUs, true) => format!("{hours}h {rem_mins}m"),
            (UiLocale::EnUs, false) => format!("{hours}h"),
        };
    }
    let days = hours / 24;
    let rem_hours = hours % 24;
    match (locale, rem_hours > 0) {
        (UiLocale::ZhCn, true) => format!("{days}天 {rem_hours}小时"),
        (UiLocale::ZhCn, false) => format!("{days}天"),
        (UiLocale::EnUs, true) => format!("{days}d {rem_hours}h"),
        (UiLocale::EnUs, false) => format!("{days}d"),
    }
}

fn format_local_datetime(unix_usec: u64) -> Option<String> {
    let secs = i64::try_from(unix_usec / 1_000_000).ok()?;
    glib::DateTime::from_unix_local(secs)
        .and_then(|dt| dt.format("%Y-%m-%d %H:%M:%S"))
        .ok()
        .map(|g| g.to_string())
}

fn format_timer_schedule_lines(
    timer: &SystemdTimerInfo,
    locale: UiLocale,
) -> (String, String) {
    let next_str = match (timer.next_unix_usec, timer.left_usec, &timer.next_text, &timer.left_text) {
        (Some(next_u), left_opt, _, _) => {
            let dt = format_local_datetime(next_u)
                .or_else(|| timer.next_text.clone())
                .unwrap_or_default();
            match (left_opt, locale) {
                (Some(lu), UiLocale::ZhCn) => {
                    let dur = format_timer_duration_localized(lu, locale);
                    format!("下次运行：{dt}（{dur}后）")
                }
                (Some(lu), UiLocale::EnUs) => {
                    let dur = format_timer_duration_localized(lu, locale);
                    format!("Next: {dt} (in {dur})")
                }
                (None, UiLocale::ZhCn) => format!("下次运行：{dt}"),
                (None, UiLocale::EnUs) => format!("Next: {dt}"),
            }
        }
        (None, _, Some(nt), Some(lt)) => match locale {
            UiLocale::ZhCn => format!("下次运行：{nt}（{lt}）"),
            UiLocale::EnUs => format!("Next: {nt} ({lt})"),
        },
        (None, _, Some(nt), None) => match locale {
            UiLocale::ZhCn => format!("下次运行：{nt}"),
            UiLocale::EnUs => format!("Next: {nt}"),
        },
        (None, _, None, _) => tr(locale, "下次运行：未排程", "Next: Not scheduled").to_string(),
    };

    let last_str = match (timer.last_unix_usec, timer.passed_usec, &timer.last_text, &timer.passed_text) {
        (Some(last_u), passed_opt, _, _) => {
            let dt = format_local_datetime(last_u)
                .or_else(|| timer.last_text.clone())
                .unwrap_or_default();
            match (passed_opt, locale) {
                (Some(pu), UiLocale::ZhCn) => {
                    let dur = format_timer_duration_localized(pu, locale);
                    format!("上次触发：{dt}（{dur}前）")
                }
                (Some(pu), UiLocale::EnUs) => {
                    let dur = format_timer_duration_localized(pu, locale);
                    format!("Last: {dt} ({dur} ago)")
                }
                (None, UiLocale::ZhCn) => format!("上次触发：{dt}"),
                (None, UiLocale::EnUs) => format!("Last: {dt}"),
            }
        }
        (None, _, Some(lt), Some(pt)) => match locale {
            UiLocale::ZhCn => format!("上次触发：{lt}（{pt}）"),
            UiLocale::EnUs => format!("Last: {lt} ({pt})"),
        },
        (None, _, Some(lt), None) => match locale {
            UiLocale::ZhCn => format!("上次触发：{lt}"),
            UiLocale::EnUs => format!("Last: {lt}"),
        },
        (None, _, None, _) => tr(locale, "上次触发：尚无记录", "Last: Never").to_string(),
    };

    (next_str, last_str)
}

#[allow(clippy::too_many_arguments)]
fn populate_timer_rows(
    container: &gtk4::Box,
    timers: &[SystemdTimerInfo],
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    reload_slot: &RefreshWeakSlot,
    jump_to_logs: &LogJumpFn,
    locale: UiLocale,
) {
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
        let unit_disp = localize_systemd_unit_label(&timer.unit, locale);
        let u_lbl = gtk4::Label::new(Some(&unit_disp));
        u_lbl.add_css_class("nd-row-title");
        u_lbl.add_css_class("nd-user-content");
        u_lbl.set_halign(gtk4::Align::Start);
        u_lbl.set_tooltip_text(Some(&timer.unit));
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
        let act_lbl = gtk4::Label::new(Some(&timer.activates));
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
        } else if timer.activates.is_empty() {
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
            let activates = timer.activates.clone();
            let rt_c = rt.clone();
            let coord_c = coord.clone();
            let slot_c = reload_slot.clone();

            let do_trigger: Rc<dyn Fn(gtk4::Button)> = {
                let act_unit = activates.clone();
                Rc::new(move |btn_w: gtk4::Button| {
                    btn_w.set_sensitive(false);
                    let u = act_unit.clone();
                    let u_async = u.clone();
                    let btn_done = btn_w.clone();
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
                            btn_done.set_sensitive(true);
                            match res {
                                Ok(()) => {
                                    coord_done.toast(&match locale {
                                        UiLocale::ZhCn => format!("已触发执行：{u}"),
                                        UiLocale::EnUs => format!("Triggered {u}"),
                                    });
                                    if let Some(slot) = slot_done.upgrade()
                                        && let Some(ref f) = *slot.borrow()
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
                                    coord_done.toast(&match locale {
                                        UiLocale::ZhCn => format!("触发定时任务失败：{err}"),
                                        UiLocale::EnUs => format!("Failed triggering task: {err}"),
                                    });
                                }
                            }
                        },
                    );
                })
            };

            run_btn.connect_clicked(move |btn| {
                if scope.is_user() {
                    do_trigger(btn.clone());
                } else {
                    let btn_c = btn.clone();
                    let trig = Rc::clone(&do_trigger);
                    let heading = match locale {
                        UiLocale::ZhCn => format!("立即运行 {}？", activates),
                        UiLocale::EnUs => format!("Run {} Now?", activates),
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
                        move || trig(btn_c),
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
            let unit = timer.unit.clone();
            let rt_c = rt.clone();
            let coord_c = coord.clone();
            let slot_c = reload_slot.clone();

            let do_toggle: Rc<dyn Fn(gtk4::Button)> = {
                let u_name = unit.clone();
                Rc::new(move |btn_w: gtk4::Button| {
                    btn_w.set_sensitive(false);
                    let u = u_name.clone();
                    let u_async = u.clone();
                    let btn_done = btn_w.clone();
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
                            btn_done.set_sensitive(true);
                            match res {
                                Ok(()) => {
                                    coord_done.toast(&match (want_enable, locale) {
                                        (true, UiLocale::ZhCn) => format!("已启用定时器：{u}"),
                                        (false, UiLocale::ZhCn) => format!("已禁用定时器：{u}"),
                                        (true, UiLocale::EnUs) => format!("Enabled timer {u}"),
                                        (false, UiLocale::EnUs) => format!("Disabled timer {u}"),
                                    });
                                    if let Some(slot) = slot_done.upgrade()
                                        && let Some(ref f) = *slot.borrow()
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
                                    coord_done.toast(&match locale {
                                        UiLocale::ZhCn => format!("切换定时器失败：{err}"),
                                        UiLocale::EnUs => format!("Failed toggling timer: {err}"),
                                    });
                                }
                            }
                        },
                    );
                })
            };

            toggle_btn.connect_clicked(move |btn| {
                if scope.is_user() && want_enable {
                    do_toggle(btn.clone());
                } else {
                    let btn_c = btn.clone();
                    let tog = Rc::clone(&do_toggle);
                    let heading = match (want_enable, locale) {
                        (true, UiLocale::ZhCn) => format!("启用定时器 {unit}？"),
                        (false, UiLocale::ZhCn) => format!("禁用定时器 {unit}？"),
                        (true, UiLocale::EnUs) => format!("Enable Timer {unit}?"),
                        (false, UiLocale::EnUs) => format!("Disable Timer {unit}?"),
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
                    confirm_destructive(Some(btn), &heading, body, accept, move || tog(btn_c));
                }
            });
        }
        actions_strip.append(&toggle_btn);

        // 3. Jump to Logs button
        let logs_target = if !timer.activates.is_empty() {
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

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_design::validate_single_language_copy;

    #[test]
    fn timers_panel_copy_and_duration_formatting_pass_single_language_audit() {
        for loc in UiLocale::ALL {
            let cnt = format_timer_count_badge(9, loc);
            assert_eq!(validate_single_language_copy(loc, &cnt), Ok(()));

            for usec in [
                500_000,
                42_000_000,
                960_000_000,
                1_000_000_000,
                3 * 3_600_000_000 + 15 * 60_000_000,
                2 * 86_400_000_000 + 5 * 3_600_000_000,
            ] {
                let d = format_timer_duration_localized(usec, loc);
                assert_eq!(
                    validate_single_language_copy(loc, &d),
                    Ok(()),
                    "duration violation ({loc:?}): {d:?}"
                );
            }

            for s in [
                tr(
                    loc,
                    "systemd 定时任务与计划调度",
                    "Systemd Timers & Scheduled Tasks",
                ),
                tr(
                    loc,
                    "查看用户与系统级定时器的下次运行时间、上次触发记录与自启状态，支持安全启停与立即运行。",
                    "Inspect user and system systemd timers with next and last trigger schedules, toggle boot activation, or run tasks immediately.",
                ),
                tr(loc, "系统级定时器", "System Timers"),
                tr(loc, "用户定时器", "User Timers"),
                tr(
                    loc,
                    "搜索定时器或关联服务名称（例如 snapper-cleanup.timer、fstrim.timer、paccache.timer）…",
                    "Filter timer or target service units (e.g. snapper-cleanup.timer, paccache.timer, fstrim.timer)...",
                ),
                tr(loc, "刷新任务", "Refresh"),
                tr(loc, "监听中", "Active"),
                tr(loc, "未激活", "Inactive"),
                tr(loc, "立即运行", "Run Now"),
                tr(loc, "启用", "Enable"),
                tr(loc, "禁用", "Disable"),
                tr(loc, "触发单元：", "Activates:"),
                tr(loc, "核心保护", "Protected"),
                tr(
                    loc,
                    "系统安全与密钥同步关键定时器受保护，禁止关闭。",
                    "Critical system security/keyring timer is protected against disabling.",
                ),
                tr(
                    loc,
                    "关键系统安全定时器受保护，禁止关闭。",
                    "Critical system timer is protected against disabling.",
                ),
            ] {
                assert_eq!(
                    validate_single_language_copy(loc, s),
                    Ok(()),
                    "copy violation for {loc:?}: {s:?}"
                );
            }
        }
    }
}
