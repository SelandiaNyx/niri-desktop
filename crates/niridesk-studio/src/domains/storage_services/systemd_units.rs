//! Domain 7 Submodule — User & System systemd Service Control Center & Boot Speed Profiler
//! (`"services"` sub-tab):
//!
//! - **Owns**:
//!   1. `"services-systemd"`: Full user (`--user`) and Polkit-authenticated system-wide
//!      (`pkexec systemctl`) unit lifecycle manager (`start`, `restart`, `stop`, `enable`, `disable`)
//!      with live search, enablement badges, critical-unit protection, merged `systemctl cat`
//!      definition popover (`build_unit_inspector_button`), and one-click journal log jump.
//!   2. `"services-boot-profile"`: `systemd-analyze time` phase breakdown & `systemd-analyze blame`
//!      top-10 slowest startup units profiler with direct log & unit inspection links.
//!   3. Shared `pub(super)` helpers (`enablement_badge_spec`, `build_unit_inspector_button`)
//!      reused by sibling `timers_panel.rs`.
//! - **Does NOT own**: systemd `.timer` scheduling UI (`timers_panel.rs`), live `journalctl` viewer
//!   (`journal_logs.rs`), or Polkit command execution (`niridesk_sys::systemd_ctrl`).
//! - **Fault-isolation & safety boundaries**: Critical core system services block `stop`/`disable`
//!   and session-fatal services block `restart`; system-level mutations require `confirm_destructive`
//!   + Polkit authorization and honor `runtime.read_only_mode`.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    BootBlameEntry, BootPerformanceReport, SystemdServiceInfo, SystemdUnitAction,
    control_systemd_unit, inspect_systemd_unit_definition, is_protected_critical_system_unit,
    is_restart_fatal_system_unit, list_systemd_services, list_systemd_unit_enablement,
    lookup_unit_enablement, probe_boot_performance,
};

use crate::domains::{
    BadgeKind, DomainCoordinator, build_disclosure, build_list, build_section_card,
    clear_box_children, confirm_destructive, configure_ellipsize, make_pill_button,
    set_badge_state, set_pill_active, set_pointer,
};
use crate::i18n_helpers::{localize_systemd_description, localize_systemd_unit_label};
use crate::runtime::{StudioInitialData, StudioRuntime};

use super::{LogJumpFn, RefreshSlot, RefreshWeakSlot};

/// Build `"services-systemd"` (User + System Polkit systemd service control center).
pub(super) fn build_systemd_units_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    jump_to_unit_logs: &LogJumpFn,
    loc: UiLocale,
) -> gtk4::Box {
    let (svc_card, svc_actions, svc_body) = build_section_card(
        tr(
            loc,
            "systemd 服务与自启控制中心",
            "Systemd Service & Unit Control Center",
        ),
        Some(tr(
            loc,
            "统一检索用户会话与系统级 systemd 服务：支持启停重启、开机自启切换、单元文件检视及一键跳转日志。",
            "Control user session and system-wide systemd units with Polkit elevation, boot enablement toggles, unit file inspection, and instant log jumping.",
        )),
    );

    let user_scope_flag = Rc::new(Cell::new(true));
    let btn_user_svcs = make_pill_button(tr(loc, "用户会话服务", "User Services"), true);
    let btn_sys_svcs = make_pill_button(tr(loc, "系统级服务", "System Services"), false);
    let svc_count_badge = gtk4::Label::new(Some(&format_unit_count_badge(
        initial.systemd_services.len(),
        loc,
    )));
    svc_count_badge.add_css_class("nd-badge");
    svc_count_badge.add_css_class("nd-tabular");
    let btn_svc_refresh = gtk4::Button::with_label(tr(loc, "刷新服务", "Refresh"));
    btn_svc_refresh.add_css_class("nd-pill-btn");
    set_pointer(&btn_svc_refresh);

    svc_actions.append(&svc_count_badge);
    svc_actions.append(&btn_user_svcs);
    svc_actions.append(&btn_sys_svcs);
    svc_actions.append(&btn_svc_refresh);

    let svc_search = gtk4::SearchEntry::builder()
        .placeholder_text(tr(
            loc,
            "搜索服务单元名称（例如 pipewire.service、xdg-desktop-portal.service）…",
            "Filter systemd unit names (e.g. pipewire.service, portal)...",
        ))
        .hexpand(true)
        .build();
    svc_search.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "搜索 systemd 服务单元",
        "Filter systemd unit names",
    ))]);
    svc_body.append(&svc_search);

    let svc_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(220)
        .max_content_height(320)
        .hexpand(true)
        .build();
    svc_scroll.add_css_class("nd-code-scroll");
    let svc_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    svc_list_box.set_margin_top(6);
    svc_list_box.set_margin_bottom(6);
    svc_list_box.set_margin_start(6);
    svc_list_box.set_margin_end(6);
    svc_scroll.set_child(Some(&svc_list_box));
    svc_body.append(&svc_scroll);

    let cached_services: Rc<RefCell<Vec<SystemdServiceInfo>>> =
        Rc::new(RefCell::new(initial.systemd_services.clone()));
    let user_enablement: Rc<RefCell<HashMap<String, String>>> =
        Rc::new(RefCell::new(HashMap::new()));
    let sys_enablement: Rc<RefCell<HashMap<String, String>>> =
        Rc::new(RefCell::new(HashMap::new()));
    let user_enablement_loaded = Rc::new(Cell::new(false));
    let sys_enablement_loaded = Rc::new(Cell::new(false));
    let svc_reload_slot: RefreshSlot = Rc::new(RefCell::new(None));
    let svc_reload_weak: RefreshWeakSlot = Rc::downgrade(&svc_reload_slot);

    populate_systemd_rows(
        &svc_list_box,
        &cached_services.borrow(),
        &user_enablement.borrow(),
        user_enablement_loaded.get(),
        runtime,
        coord,
        &svc_reload_weak,
        jump_to_unit_logs,
        loc,
    );

    let svc_search_seq = Rc::new(Cell::new(0_u64));
    let reload_services: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let scope_ref = Rc::clone(&user_scope_flag);
        let search_w = svc_search.clone();
        let list_w = svc_list_box.clone();
        let count_lbl = svc_count_badge.clone();
        let seq_ref = Rc::clone(&svc_search_seq);
        let slot_w = svc_reload_weak.clone();
        let btn_rf = btn_svc_refresh.clone();
        let cached_r = Rc::clone(&cached_services);
        let u_en_r = Rc::clone(&user_enablement);
        let s_en_r = Rc::clone(&sys_enablement);
        let u_loaded_r = Rc::clone(&user_enablement_loaded);
        let s_loaded_r = Rc::clone(&sys_enablement_loaded);
        let jump_r = Rc::clone(jump_to_unit_logs);

        Rc::new(move || {
            let user_scope = scope_ref.get();
            let kw = search_w.text().to_string();
            let seq = seq_ref.get().wrapping_add(1);
            seq_ref.set(seq);
            btn_rf.set_sensitive(false);
            let btn_done = btn_rf.clone();
            let seq_check = Rc::clone(&seq_ref);
            let list_done = list_w.clone();
            let count_done = count_lbl.clone();
            let rt_done = rt.clone();
            let coord_done = coord_c.clone();
            let slot_done = slot_w.clone();
            let cached_done = Rc::clone(&cached_r);
            let u_en_done = Rc::clone(&u_en_r);
            let s_en_done = Rc::clone(&s_en_r);
            let u_loaded_done = Rc::clone(&u_loaded_r);
            let s_loaded_done = Rc::clone(&s_loaded_r);
            let jump_done = Rc::clone(&jump_r);

            coord_c.spawn_scoped(
                &rt,
                async move {
                    let filt = if kw.trim().is_empty() {
                        None
                    } else {
                        Some(kw.as_str())
                    };
                    let (svcs_res, enable_map) = tokio::join!(
                        list_systemd_services(user_scope, filt),
                        list_systemd_unit_enablement(user_scope),
                    );
                    (svcs_res.map_err(|e| e.to_string()), enable_map)
                },
                move |(svcs_res, enable_map)| {
                    if seq_check.get() != seq {
                        return;
                    }
                    btn_done.set_sensitive(true);
                    let units = match svcs_res {
                        Ok(u) => u,
                        Err(err) => {
                            set_badge_state(
                                &count_done,
                                BadgeKind::Err,
                                tr(loc, "读取失败", "Load Failed"),
                            );
                            count_done.set_tooltip_text(Some(&err));
                            clear_box_children(&list_done);
                            let err_lbl = gtk4::Label::new(Some(&match loc {
                                UiLocale::ZhCn => format!("读取 systemd 服务列表失败：{err}"),
                                UiLocale::EnUs => format!("Failed listing systemd services: {err}"),
                            }));
                            err_lbl.add_css_class("nd-caption");
                            err_lbl.add_css_class("error");
                            err_lbl.set_halign(gtk4::Align::Start);
                            err_lbl.set_wrap(true);
                            list_done.append(&err_lbl);
                            coord_done.toast(&match loc {
                                UiLocale::ZhCn => format!("读取服务列表失败：{err}"),
                                UiLocale::EnUs => format!("Failed loading services: {err}"),
                            });
                            return;
                        }
                    };
                    *cached_done.borrow_mut() = units.clone();
                    if user_scope {
                        *u_en_done.borrow_mut() = enable_map;
                        u_loaded_done.set(true);
                    } else {
                        *s_en_done.borrow_mut() = enable_map;
                        s_loaded_done.set(true);
                    }
                    set_badge_state(
                        &count_done,
                        BadgeKind::Neutral,
                        &format_unit_count_badge(units.len(), loc),
                    );
                    count_done.set_tooltip_text(None);
                    let map_ref = if user_scope {
                        u_en_done.borrow()
                    } else {
                        s_en_done.borrow()
                    };
                    populate_systemd_rows(
                        &list_done,
                        &units,
                        &map_ref,
                        true,
                        &rt_done,
                        &coord_done,
                        &slot_done,
                        &jump_done,
                        loc,
                    );
                },
            );
        })
    };
    *svc_reload_slot.borrow_mut() = Some(Rc::clone(&reload_services));
    {
        let slot_clear = Rc::clone(&svc_reload_slot);
        svc_card.connect_destroy(move |_| {
            *slot_clear.borrow_mut() = None;
        });
    }

    // Non-blocking initial load for enablement states (and units if fast-init left them empty)
    {
        let rt_init = runtime.clone();
        let coord_init = coord.clone();
        let scope_init = Rc::clone(&user_scope_flag);
        let list_init = svc_list_box;
        let count_init = svc_count_badge;
        let cached_init = Rc::clone(&cached_services);
        let u_en_init = Rc::clone(&user_enablement);
        let u_loaded_init = Rc::clone(&user_enablement_loaded);
        let slot_init = svc_reload_weak;
        let jump_init = Rc::clone(jump_to_unit_logs);
        let need_units = initial.systemd_services.is_empty();

        coord.spawn_scoped(
            runtime,
            async move {
                let svcs_res = if need_units {
                    Some(
                        list_systemd_services(true, None)
                            .await
                            .map_err(|e| e.to_string()),
                    )
                } else {
                    None
                };
                let enable_map = list_systemd_unit_enablement(true).await;
                (svcs_res, enable_map)
            },
            move |(svcs_res, enable_map)| {
                *u_en_init.borrow_mut() = enable_map;
                u_loaded_init.set(true);
                if let Some(res) = svcs_res {
                    match res {
                        Ok(svcs) => {
                            *cached_init.borrow_mut() = svcs;
                        }
                        Err(err) => {
                            if scope_init.get() {
                                set_badge_state(
                                    &count_init,
                                    BadgeKind::Err,
                                    tr(loc, "读取失败", "Load Failed"),
                                );
                                count_init.set_tooltip_text(Some(&err));
                                clear_box_children(&list_init);
                                let err_lbl = gtk4::Label::new(Some(&match loc {
                                    UiLocale::ZhCn => format!("读取用户会话服务失败：{err}"),
                                    UiLocale::EnUs => {
                                        format!("Failed loading user services: {err}")
                                    }
                                }));
                                err_lbl.add_css_class("nd-caption");
                                err_lbl.add_css_class("error");
                                err_lbl.set_halign(gtk4::Align::Start);
                                err_lbl.set_wrap(true);
                                list_init.append(&err_lbl);
                            }
                            return;
                        }
                    }
                }
                if scope_init.get() {
                    let units = cached_init.borrow();
                    set_badge_state(
                        &count_init,
                        BadgeKind::Neutral,
                        &format_unit_count_badge(units.len(), loc),
                    );
                    populate_systemd_rows(
                        &list_init,
                        &units,
                        &u_en_init.borrow(),
                        true,
                        &rt_init,
                        &coord_init,
                        &slot_init,
                        &jump_init,
                        loc,
                    );
                }
            },
        );
    }

    {
        let scope_ref = Rc::clone(&user_scope_flag);
        let b_u = btn_user_svcs.clone();
        let b_s = btn_sys_svcs.clone();
        let rel = Rc::clone(&reload_services);
        btn_user_svcs.connect_clicked(move |_| {
            scope_ref.set(true);
            set_pill_active(&b_u, true);
            set_pill_active(&b_s, false);
            rel();
        });
    }
    {
        let scope_ref = Rc::clone(&user_scope_flag);
        let b_u = btn_user_svcs;
        let b_s = btn_sys_svcs.clone();
        let rel = Rc::clone(&reload_services);
        btn_sys_svcs.connect_clicked(move |_| {
            scope_ref.set(false);
            set_pill_active(&b_u, false);
            set_pill_active(&b_s, true);
            rel();
        });
    }
    {
        let rel = Rc::clone(&reload_services);
        btn_svc_refresh.connect_clicked(move |_| rel());
    }
    {
        let rel_weak = Rc::downgrade(&reload_services);
        let seq_ref = Rc::clone(&svc_search_seq);
        svc_search.connect_search_changed(move |_| {
            let seq = seq_ref.get().wrapping_add(1);
            seq_ref.set(seq);
            let seq_check = Rc::clone(&seq_ref);
            let rel_w = rel_weak.clone();
            glib::timeout_add_local_once(Duration::from_millis(180), move || {
                if seq_check.get() == seq
                    && let Some(rel_c) = rel_w.upgrade()
                {
                    rel_c();
                }
            });
        });
    }

    svc_card
}

/// Build `"services-boot-profile"` (Boot Speed & Startup Impact Profiler).
pub(super) fn build_boot_profile_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    jump_to_unit_logs: &LogJumpFn,
    loc: UiLocale,
) -> gtk4::Box {
    let (boot_card, boot_actions, boot_body) = build_section_card(
        tr(loc, "启动耗时与服务影响分析", "Boot Speed & Startup Impact"),
        Some(tr(
            loc,
            "统计固件、引导器、内核与用户空间启动阶段耗时，快速定位拖慢开机的后台服务。",
            "Analyze firmware, bootloader, kernel, initrd, and userspace boot stages and rank the slowest startup units.",
        )),
    );

    let boot_total_badge = gtk4::Label::new(Some(tr(loc, "分析中…", "Profiling...")));
    boot_total_badge.add_css_class("nd-badge");
    boot_total_badge.add_css_class("nd-badge-accent");
    boot_total_badge.add_css_class("nd-tabular");
    let btn_boot_refresh = gtk4::Button::with_label(tr(loc, "刷新分析", "Refresh"));
    btn_boot_refresh.add_css_class("nd-pill-btn");
    set_pointer(&btn_boot_refresh);
    boot_actions.append(&boot_total_badge);
    boot_actions.append(&btn_boot_refresh);

    let boot_content_box = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    let boot_loading_lbl = gtk4::Label::new(Some(tr(
        loc,
        "正在后台采集系统启动耗时指标…",
        "Collecting boot timing metrics in the background...",
    )));
    boot_loading_lbl.add_css_class("nd-caption");
    boot_loading_lbl.set_halign(gtk4::Align::Start);
    boot_content_box.append(&boot_loading_lbl);
    boot_body.append(&boot_content_box);

    let refresh_boot_profile: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let box_w = boot_content_box;
        let badge_w = boot_total_badge;
        let btn_rf = btn_boot_refresh.clone();
        let jump_w = Rc::clone(jump_to_unit_logs);
        Rc::new(move || {
            btn_rf.set_sensitive(false);
            let btn_done = btn_rf.clone();
            let rt_done = rt.clone();
            let coord_done = coord_c.clone();
            let box_done = box_w.clone();
            let badge_done = badge_w.clone();
            let jump_done = Rc::clone(&jump_w);
            coord_c.spawn_scoped(&rt, probe_boot_performance(64), move |report| {
                btn_done.set_sensitive(true);
                populate_boot_profile_ui(
                    &box_done,
                    &badge_done,
                    &report,
                    &rt_done,
                    &coord_done,
                    &jump_done,
                    loc,
                );
            });
        })
    };
    refresh_boot_profile();
    {
        let ref_boot = Rc::clone(&refresh_boot_profile);
        btn_boot_refresh.connect_clicked(move |_| ref_boot());
    }

    boot_card
}

fn format_unit_count_badge(count: usize, locale: UiLocale) -> String {
    match locale {
        UiLocale::ZhCn => format!("{count} 项服务"),
        UiLocale::EnUs => format!("{count} Units"),
    }
}

fn format_duration_compact(ms: u64, locale: UiLocale) -> String {
    if ms < 1_000 {
        return match locale {
            UiLocale::ZhCn => format!("{ms}毫秒"),
            UiLocale::EnUs => format!("{ms}ms"),
        };
    }
    if ms < 60_000 {
        let secs = ms as f64 / 1000.0;
        return match locale {
            UiLocale::ZhCn => format!("{secs:.2}秒"),
            UiLocale::EnUs => format!("{secs:.2}s"),
        };
    }
    let mins = ms / 60_000;
    let rem_s = (ms % 60_000) as f64 / 1000.0;
    match locale {
        UiLocale::ZhCn => format!("{mins}分 {rem_s:.1}秒"),
        UiLocale::EnUs => format!("{mins}m {rem_s:.1}s"),
    }
}

fn format_boot_total_badge(total_ms: Option<u64>, locale: UiLocale) -> String {
    match (total_ms, locale) {
        (Some(ms), UiLocale::ZhCn) => format!("总计 {}", format_duration_compact(ms, locale)),
        (Some(ms), UiLocale::EnUs) => format!("Total {}", format_duration_compact(ms, locale)),
        (None, UiLocale::ZhCn) => "分析完成".to_string(),
        (None, UiLocale::EnUs) => "Ready".to_string(),
    }
}

/// Shared systemd unit enablement badge & toggle-guard helper (`systemd_units.rs` & `timers_panel.rs`).
pub(super) fn enablement_badge_spec(
    state: Option<&str>,
    enablement_loaded: bool,
    locale: UiLocale,
) -> (BadgeKind, &'static str, bool, Option<&'static str>) {
    match state {
        Some("enabled" | "enabled-runtime") => (
            BadgeKind::Accent,
            tr(locale, "开机自启", "Enabled"),
            true,
            None,
        ),
        Some("disabled") => (
            BadgeKind::Neutral,
            tr(locale, "已禁用", "Disabled"),
            false,
            None,
        ),
        Some("masked" | "masked-runtime") => (
            BadgeKind::Err,
            tr(locale, "已屏蔽", "Masked"),
            false,
            Some(tr(
                locale,
                "该单元已被屏蔽，暂不支持直接切换开机自启。",
                "This unit is masked and cannot be toggled directly.",
            )),
        ),
        Some("static" | "indirect" | "generated" | "transient" | "alias") => (
            BadgeKind::Neutral,
            tr(locale, "静态", "Static"),
            false,
            Some(tr(
                locale,
                "静态或动态生成单元由系统依赖按需拉起，无需手动设置开机自启。",
                "Static or generated units are activated by dependencies and cannot be toggled.",
            )),
        ),
        Some("unknown") => (
            BadgeKind::Neutral,
            tr(locale, "未知", "Unknown"),
            false,
            Some(tr(
                locale,
                "未能确认该单元的开机自启状态，暂不支持直接切换。",
                "Boot enablement state could not be determined for this unit.",
            )),
        ),
        Some(_) => (
            BadgeKind::Neutral,
            tr(locale, "其他", "Other"),
            false,
            Some(tr(
                locale,
                "该单元当前处于特殊安装状态，不支持在此切换开机自启。",
                "This unit has a special install state and cannot be toggled here.",
            )),
        ),
        None if enablement_loaded => (
            BadgeKind::Neutral,
            tr(locale, "静态", "Static"),
            false,
            Some(tr(
                locale,
                "动态或临时运行单元无独立启用配置。",
                "Transient or dynamic units have no standalone enablement file.",
            )),
        ),
        None => (
            BadgeKind::Neutral,
            tr(locale, "检测中", "Checking"),
            false,
            Some(tr(
                locale,
                "正在读取服务开机自启状态…",
                "Loading unit boot enablement state...",
            )),
        ),
    }
}

/// Shared unit definition inspector popover (`systemctl [--user] cat`).
pub(super) fn build_unit_inspector_button(
    unit: &str,
    user_scope: bool,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    button_label: &str,
    locale: UiLocale,
) -> gtk4::MenuButton {
    let mb = gtk4::MenuButton::builder().label(button_label).build();
    mb.add_css_class("nd-cpu-menu");
    mb.set_tooltip_text(Some(tr(
        locale,
        "查看该单元的完整配置定义与覆写片段",
        "Inspect merged unit file definition and drop-in overrides",
    )));
    set_pointer(&mb);

    let popover = gtk4::Popover::builder()
        .has_arrow(true)
        .autohide(true)
        .build();

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    root.set_margin_top(10);
    root.set_margin_bottom(10);
    root.set_margin_start(10);
    root.set_margin_end(10);
    root.set_size_request(420, -1);

    let head = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let u_lbl = gtk4::Label::new(Some(unit));
    u_lbl.add_css_class("nd-nav-title");
    u_lbl.add_css_class("nd-user-content");
    u_lbl.set_halign(gtk4::Align::Start);
    u_lbl.set_hexpand(true);
    configure_ellipsize(&u_lbl, 44);

    let scope_badge = gtk4::Label::new(Some(if user_scope {
        tr(locale, "用户会话", "User Scope")
    } else {
        tr(locale, "系统级", "System Scope")
    }));
    scope_badge.add_css_class("nd-badge");
    scope_badge.add_css_class("nd-badge-accent");
    head.append(&u_lbl);
    head.append(&scope_badge);
    root.append(&head);

    let code_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Automatic)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_width(400)
        .min_content_height(240)
        .max_content_height(380)
        .build();
    code_scroll.add_css_class("nd-code-scroll");

    let tv = gtk4::TextView::builder()
        .editable(false)
        .monospace(true)
        .top_margin(8)
        .bottom_margin(8)
        .left_margin(10)
        .right_margin(10)
        .build();
    tv.add_css_class("nd-code-editor");
    tv.add_css_class("nd-user-content");
    tv.buffer().set_text(tr(
        locale,
        "正在读取单元定义文件…",
        "Loading unit definition...",
    ));
    code_scroll.set_child(Some(&tv));
    root.append(&code_scroll);
    popover.set_child(Some(&root));
    mb.set_popover(Some(&popover));

    let unit_owned = unit.to_string();
    let rt_c = rt.clone();
    let coord_c = coord.clone();
    let tv_c = tv;
    let pop_seq = Rc::new(Cell::new(0_u64));
    popover.connect_visible_notify(move |pop| {
        if !pop.is_visible() {
            return;
        }
        let seq = pop_seq.get().wrapping_add(1);
        pop_seq.set(seq);
        let seq_check = Rc::clone(&pop_seq);
        let buf = tv_c.buffer();
        buf.set_text(tr(
            locale,
            "正在读取单元定义文件…",
            "Loading unit definition...",
        ));
        let u = unit_owned.clone();
        let buf_done = buf.clone();
        coord_c.spawn_scoped(
            &rt_c,
            async move {
                inspect_systemd_unit_definition(&u, user_scope)
                    .await
                    .map_err(|e| e.to_string())
            },
            move |res| {
                if seq_check.get() != seq {
                    return;
                }
                match res {
                    Ok(content) if !content.trim().is_empty() => buf_done.set_text(&content),
                    Ok(_) => buf_done.set_text(tr(
                        locale,
                        "未找到该单元的配置文件内容。",
                        "No unit definition content found.",
                    )),
                    Err(err) => buf_done.set_text(&match locale {
                        UiLocale::ZhCn => format!("无法读取单元定义：{err}"),
                        UiLocale::EnUs => format!("Failed reading unit definition: {err}"),
                    }),
                }
            },
        );
    });

    mb
}

#[allow(clippy::too_many_arguments)]
fn populate_systemd_rows(
    container: &gtk4::Box,
    services: &[SystemdServiceInfo],
    enablement_map: &HashMap<String, String>,
    enablement_loaded: bool,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    reload_slot: &RefreshWeakSlot,
    jump_to_logs: &LogJumpFn,
    locale: UiLocale,
) {
    clear_box_children(container);
    if services.is_empty() {
        let empty = gtk4::Label::new(Some(tr(
            locale,
            "未找到匹配的 systemd 服务单元。",
            "No matching systemd units found.",
        )));
        empty.add_css_class("nd-caption");
        empty.set_halign(gtk4::Align::Start);
        container.append(&empty);
        return;
    }

    const MAX_VISIBLE_UNITS: usize = 28;
    let units_list = build_list();
    for svc in services.iter().take(MAX_VISIBLE_UNITS) {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        row.add_css_class("nd-row");
        row.add_css_class("compact");

        let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        col.set_hexpand(true);

        let hdr_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let unit_disp = localize_systemd_unit_label(&svc.unit, locale);
        let u_lbl = gtk4::Label::new(Some(&unit_disp));
        u_lbl.add_css_class("nd-row-title");
        u_lbl.add_css_class("nd-user-content");
        u_lbl.set_halign(gtk4::Align::Start);
        u_lbl.set_tooltip_text(Some(&svc.unit));
        configure_ellipsize(&u_lbl, 28);
        hdr_line.append(&u_lbl);

        let is_active = svc.active_state == "active";
        let state_badge = gtk4::Label::new(None);
        if is_active {
            set_badge_state(&state_badge, BadgeKind::Ok, tr(locale, "运行中", "Active"));
        } else if svc.active_state == "failed" {
            set_badge_state(&state_badge, BadgeKind::Err, tr(locale, "失败", "Failed"));
        } else {
            set_badge_state(
                &state_badge,
                BadgeKind::Neutral,
                tr(locale, "未运行", "Inactive"),
            );
        }
        hdr_line.append(&state_badge);

        let raw_enable_state = lookup_unit_enablement(enablement_map, &svc.unit);
        let (en_kind, en_text, is_enabled_state, non_toggle_reason) =
            enablement_badge_spec(raw_enable_state, enablement_loaded, locale);
        let enable_badge = gtk4::Label::new(None);
        set_badge_state(&enable_badge, en_kind, en_text);
        hdr_line.append(&enable_badge);

        let is_protected = !svc.user_scope && is_protected_critical_system_unit(&svc.unit);
        if is_protected {
            let prot_badge = gtk4::Label::new(None);
            set_badge_state(
                &prot_badge,
                BadgeKind::Warn,
                tr(locale, "核心保护", "Protected"),
            );
            prot_badge.set_tooltip_text(Some(tr(
                locale,
                "系统核心引导或会话关键单元受保护，禁止停止或禁用。",
                "Critical system or session unit is protected against Stop and Disable.",
            )));
            hdr_line.append(&prot_badge);
        }

        let desc_txt = localize_systemd_description(&svc.unit, &svc.description, locale);
        let d_lbl = gtk4::Label::new(Some(&desc_txt));
        d_lbl.add_css_class("nd-caption");
        d_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&d_lbl, 44);

        col.append(&hdr_line);
        col.append(&d_lbl);
        row.append(&col);

        let actions_strip = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        actions_strip.set_valign(gtk4::Align::Center);

        let runtime_actions: &[SystemdUnitAction] = if is_active {
            &[SystemdUnitAction::Restart, SystemdUnitAction::Stop]
        } else {
            &[SystemdUnitAction::Start]
        };

        for &action in runtime_actions {
            let btn = make_systemd_action_button(
                svc,
                action,
                is_protected,
                None,
                rt,
                &state_badge,
                &enable_badge,
                coord,
                reload_slot,
                locale,
            );
            actions_strip.append(&btn);
        }

        let enable_action = if is_enabled_state {
            SystemdUnitAction::Disable
        } else {
            SystemdUnitAction::Enable
        };
        let can_toggle_enablement = matches!(
            raw_enable_state,
            Some("enabled" | "enabled-runtime" | "disabled")
        );
        let disable_reason = if !can_toggle_enablement {
            non_toggle_reason
        } else {
            None
        };
        let toggle_btn = make_systemd_action_button(
            svc,
            enable_action,
            is_protected,
            disable_reason,
            rt,
            &state_badge,
            &enable_badge,
            coord,
            reload_slot,
            locale,
        );
        actions_strip.append(&toggle_btn);

        let logs_btn = make_pill_button(tr(locale, "日志", "Logs"), false);
        logs_btn.set_tooltip_text(Some(tr(
            locale,
            "在日志检视器中过滤并查看该服务单元日志",
            "Filter and inspect live journal logs for this unit",
        )));
        {
            let u = svc.unit.clone();
            let u_scope = svc.user_scope;
            let jump_c = Rc::clone(jump_to_logs);
            logs_btn.connect_clicked(move |_| jump_c(&u, u_scope));
        }
        actions_strip.append(&logs_btn);

        let def_btn = build_unit_inspector_button(
            &svc.unit,
            svc.user_scope,
            rt,
            coord,
            tr(locale, "定义", "Unit"),
            locale,
        );
        actions_strip.append(&def_btn);

        row.append(&actions_strip);
        units_list.append(&row);
    }
    container.append(&units_list);

    if services.len() > MAX_VISIBLE_UNITS {
        let extra = services.len() - MAX_VISIBLE_UNITS;
        let more_lbl = gtk4::Label::new(Some(&match locale {
            UiLocale::ZhCn => {
                format!("已显示前 {MAX_VISIBLE_UNITS} 项服务，另有 {extra} 项未展开，请使用上方搜索缩小范围。")
            }
            UiLocale::EnUs => {
                format!("Showing first {MAX_VISIBLE_UNITS} units (+{extra} more). Filter above to narrow results.")
            }
        }));
        more_lbl.add_css_class("nd-caption");
        more_lbl.set_halign(gtk4::Align::Start);
        more_lbl.set_xalign(0.0);
        more_lbl.set_wrap(true);
        container.append(&more_lbl);
    }
}

#[allow(clippy::too_many_arguments)]
fn make_systemd_action_button(
    svc: &SystemdServiceInfo,
    action: SystemdUnitAction,
    is_protected: bool,
    static_block_reason: Option<&'static str>,
    rt: &StudioRuntime,
    state_badge: &gtk4::Label,
    enable_badge: &gtk4::Label,
    coord: &DomainCoordinator,
    reload_slot: &RefreshWeakSlot,
    locale: UiLocale,
) -> gtk4::Button {
    let label_txt = match action {
        SystemdUnitAction::Start => tr(locale, "启动", "Start"),
        SystemdUnitAction::Restart => tr(locale, "重启", "Restart"),
        SystemdUnitAction::Stop => tr(locale, "停止", "Stop"),
        SystemdUnitAction::Enable => tr(locale, "设为自启", "Enable"),
        SystemdUnitAction::Disable => tr(locale, "禁用自启", "Disable"),
    };
    let b = gtk4::Button::with_label(label_txt);
    if action == SystemdUnitAction::Stop {
        b.add_css_class("nd-action-danger");
    } else {
        b.add_css_class("nd-pill-btn");
    }
    set_pointer(&b);

    let restart_fatal = !svc.user_scope
        && action == SystemdUnitAction::Restart
        && is_restart_fatal_system_unit(&svc.unit);
    let stop_or_disable_protected =
        is_protected && matches!(action, SystemdUnitAction::Stop | SystemdUnitAction::Disable);

    if rt.read_only_mode {
        b.set_sensitive(false);
        b.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
    } else if stop_or_disable_protected {
        b.set_sensitive(false);
        b.set_tooltip_text(Some(tr(
            locale,
            "关键系统或会话核心服务受保护，禁止停止或禁用以防系统崩溃。",
            "Critical system/session unit is protected; Stop and Disable are blocked.",
        )));
    } else if restart_fatal {
        b.set_sensitive(false);
        b.set_tooltip_text(Some(tr(
            locale,
            "重启消息总线或登录会话服务将立即中断当前图形桌面。",
            "Restarting the core bus or login manager would immediately terminate the active desktop.",
        )));
    } else if let Some(reason) = static_block_reason {
        b.set_sensitive(false);
        b.set_tooltip_text(Some(reason));
    } else if !svc.user_scope {
        b.set_tooltip_text(Some(tr(
            locale,
            "通过 Polkit 管理员权限控制系统级服务单元",
            "Control this system unit via Polkit administrator authentication",
        )));
    }

    let unit_name = svc.unit.clone();
    let user_scope = svc.user_scope;
    let unit_disp = localize_systemd_unit_label(&svc.unit, locale);
    let rt_c = rt.clone();
    let rt_click = rt.clone();
    let state_b = state_badge.clone();
    let enable_b = enable_badge.clone();
    let coord_c = coord.clone();
    let slot_c = reload_slot.clone();

    let run_unit_action: Rc<dyn Fn(gtk4::Button)> = {
        let u_label = unit_disp.clone();
        Rc::new(move |btn_w: gtk4::Button| {
            btn_w.set_sensitive(false);
            let u = unit_name.clone();
            let ul = u_label.clone();
            let state_done = state_b.clone();
            let enable_done = enable_b.clone();
            let btn_done = btn_w.clone();
            let coord_done = coord_c.clone();
            let slot_done = slot_c.clone();
            coord_c.spawn_scoped(
                &rt_c,
                async move {
                    control_systemd_unit(&u, user_scope, action)
                        .await
                        .map_err(|e| e.to_string())
                },
                move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(()) => {
                            match action {
                                SystemdUnitAction::Stop => set_badge_state(
                                    &state_done,
                                    BadgeKind::Neutral,
                                    tr(locale, "已停止", "Stopped"),
                                ),
                                SystemdUnitAction::Start | SystemdUnitAction::Restart => {
                                    set_badge_state(
                                        &state_done,
                                        BadgeKind::Ok,
                                        tr(locale, "运行中", "Active"),
                                    );
                                }
                                SystemdUnitAction::Enable => set_badge_state(
                                    &enable_done,
                                    BadgeKind::Accent,
                                    tr(locale, "开机自启", "Enabled"),
                                ),
                                SystemdUnitAction::Disable => set_badge_state(
                                    &enable_done,
                                    BadgeKind::Neutral,
                                    tr(locale, "已禁用", "Disabled"),
                                ),
                            }
                            coord_done.toast(&format_unit_action_toast(action, &ul, locale));
                            if let Some(slot) = slot_done.upgrade()
                                && let Some(ref f) = *slot.borrow()
                            {
                                f();
                            }
                        }
                        Err(err) => {
                            // Do NOT overwrite runtime `state_badge` when an enable/disable call fails.
                            if matches!(
                                action,
                                SystemdUnitAction::Enable | SystemdUnitAction::Disable
                            ) {
                                enable_done.set_tooltip_text(Some(&err));
                            } else {
                                set_badge_state(
                                    &state_done,
                                    BadgeKind::Err,
                                    tr(locale, "失败", "Failed"),
                                );
                                state_done.set_tooltip_text(Some(&err));
                            }
                            coord_done.toast(&match locale {
                                UiLocale::ZhCn => format!("服务控制失败 ({ul})：{err}"),
                                UiLocale::EnUs => format!("Service control failed ({ul}): {err}"),
                            });
                        }
                    }
                },
            );
        })
    };

    let unit_for_confirm = unit_disp;
    let blocked_permanently =
        rt.read_only_mode || stop_or_disable_protected || restart_fatal || static_block_reason.is_some();

    b.connect_clicked(move |btn| {
        if rt_click.read_only_mode || blocked_permanently {
            return;
        }
        let needs_confirm =
            !user_scope || matches!(action, SystemdUnitAction::Stop | SystemdUnitAction::Disable);
        if needs_confirm {
            let btn_c = btn.clone();
            let run_c = Rc::clone(&run_unit_action);
            let (heading, body, accept_lbl) =
                build_systemd_confirm_copy(&unit_for_confirm, user_scope, action, locale);
            confirm_destructive(Some(btn), &heading, body, accept_lbl, move || {
                run_c(btn_c)
            });
        } else {
            run_unit_action(btn.clone());
        }
    });

    b
}

fn format_unit_action_toast(
    action: SystemdUnitAction,
    unit_label: &str,
    locale: UiLocale,
) -> String {
    match (action, locale) {
        (SystemdUnitAction::Start, UiLocale::ZhCn) => format!("已启动服务：{unit_label}"),
        (SystemdUnitAction::Restart, UiLocale::ZhCn) => format!("已重启服务：{unit_label}"),
        (SystemdUnitAction::Stop, UiLocale::ZhCn) => format!("已停止服务：{unit_label}"),
        (SystemdUnitAction::Enable, UiLocale::ZhCn) => format!("已开启自启：{unit_label}"),
        (SystemdUnitAction::Disable, UiLocale::ZhCn) => format!("已禁用自启：{unit_label}"),
        (SystemdUnitAction::Start, UiLocale::EnUs) => format!("Started {unit_label}"),
        (SystemdUnitAction::Restart, UiLocale::EnUs) => format!("Restarted {unit_label}"),
        (SystemdUnitAction::Stop, UiLocale::EnUs) => format!("Stopped {unit_label}"),
        (SystemdUnitAction::Enable, UiLocale::EnUs) => format!("Enabled at boot: {unit_label}"),
        (SystemdUnitAction::Disable, UiLocale::EnUs) => format!("Disabled at boot: {unit_label}"),
    }
}

fn build_systemd_confirm_copy(
    unit_label: &str,
    user_scope: bool,
    action: SystemdUnitAction,
    locale: UiLocale,
) -> (String, &'static str, &'static str) {
    let heading = match (user_scope, action, locale) {
        (true, SystemdUnitAction::Stop, UiLocale::ZhCn) => format!("停止用户服务 {unit_label}？"),
        (true, SystemdUnitAction::Disable, UiLocale::ZhCn) => {
            format!("禁用用户服务自启 {unit_label}？")
        }
        (false, SystemdUnitAction::Start, UiLocale::ZhCn) => format!("启动系统服务 {unit_label}？"),
        (false, SystemdUnitAction::Restart, UiLocale::ZhCn) => {
            format!("重启系统服务 {unit_label}？")
        }
        (false, SystemdUnitAction::Stop, UiLocale::ZhCn) => format!("停止系统服务 {unit_label}？"),
        (false, SystemdUnitAction::Enable, UiLocale::ZhCn) => {
            format!("开启系统服务自启 {unit_label}？")
        }
        (false, SystemdUnitAction::Disable, UiLocale::ZhCn) => {
            format!("禁用系统服务自启 {unit_label}？")
        }
        (_, _, UiLocale::ZhCn) => format!("修改服务 {unit_label}？"),
        (true, SystemdUnitAction::Stop, UiLocale::EnUs) => format!("Stop User Service {unit_label}?"),
        (true, SystemdUnitAction::Disable, UiLocale::EnUs) => {
            format!("Disable User Service {unit_label}?")
        }
        (false, SystemdUnitAction::Start, UiLocale::EnUs) => {
            format!("Start System Service {unit_label}?")
        }
        (false, SystemdUnitAction::Restart, UiLocale::EnUs) => {
            format!("Restart System Service {unit_label}?")
        }
        (false, SystemdUnitAction::Stop, UiLocale::EnUs) => {
            format!("Stop System Service {unit_label}?")
        }
        (false, SystemdUnitAction::Enable, UiLocale::EnUs) => {
            format!("Enable System Service {unit_label}?")
        }
        (false, SystemdUnitAction::Disable, UiLocale::EnUs) => {
            format!("Disable System Service {unit_label}?")
        }
        (_, _, UiLocale::EnUs) => format!("Modify Service {unit_label}?"),
    };

    let body = if user_scope {
        tr(
            locale,
            "停止或禁用关键用户会话服务可能中断桌面、音频或输入法功能。",
            "Stopping or disabling core session services may interrupt active desktop, audio, or input features.",
        )
    } else {
        tr(
            locale,
            "系统级单元操作将通过 Polkit 请求管理员鉴权，请确认是否继续。",
            "Controlling a system-wide systemd unit requires administrator authentication via Polkit.",
        )
    };

    let accept = match (action, locale) {
        (SystemdUnitAction::Start, UiLocale::ZhCn) => "启动服务",
        (SystemdUnitAction::Restart, UiLocale::ZhCn) => "重启服务",
        (SystemdUnitAction::Stop, UiLocale::ZhCn) => "停止服务",
        (SystemdUnitAction::Enable, UiLocale::ZhCn) => "开启自启",
        (SystemdUnitAction::Disable, UiLocale::ZhCn) => "禁用自启",
        (SystemdUnitAction::Start, UiLocale::EnUs) => "Start Service",
        (SystemdUnitAction::Restart, UiLocale::EnUs) => "Restart Service",
        (SystemdUnitAction::Stop, UiLocale::EnUs) => "Stop Service",
        (SystemdUnitAction::Enable, UiLocale::EnUs) => "Enable Unit",
        (SystemdUnitAction::Disable, UiLocale::EnUs) => "Disable Unit",
    };

    (heading, body, accept)
}

fn select_top_boot_blame_entries(entries: &[BootBlameEntry], cap: usize) -> Vec<&BootBlameEntry> {
    let non_device: Vec<&BootBlameEntry> = entries
        .iter()
        .filter(|e| !e.unit.ends_with(".device"))
        .take(cap)
        .collect();
    if !non_device.is_empty() {
        non_device
    } else {
        entries.iter().take(cap).collect()
    }
}

fn populate_boot_profile_ui(
    container: &gtk4::Box,
    badge: &gtk4::Label,
    report: &BootPerformanceReport,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    jump_to_logs: &LogJumpFn,
    locale: UiLocale,
) {
    clear_box_children(container);

    if !report.available {
        set_badge_state(
            badge,
            BadgeKind::Neutral,
            tr(locale, "暂不可用", "Unavailable"),
        );
        let empty = gtk4::Label::new(Some(tr(
            locale,
            "当前环境暂不支持启动耗时分析（常见于容器环境或系统启动尚未完成）。",
            "Boot timing breakdown is unavailable in this environment (common inside containers or while boot is in progress).",
        )));
        empty.add_css_class("nd-caption");
        empty.set_halign(gtk4::Align::Start);
        empty.set_xalign(0.0);
        empty.set_wrap(true);
        container.append(&empty);
        return;
    }

    let total_kind = match report.total_ms {
        Some(ms) if ms >= 45_000 => BadgeKind::Warn,
        _ => BadgeKind::Ok,
    };
    set_badge_state(
        badge,
        total_kind,
        &format_boot_total_badge(report.total_ms, locale),
    );

    let stages: [(&str, Option<u64>); 5] = [
        (tr(locale, "固件初始化", "Firmware"), report.firmware_ms),
        (tr(locale, "引导加载器", "Bootloader"), report.loader_ms),
        (tr(locale, "Linux 内核", "Kernel"), report.kernel_ms),
        (tr(locale, "初始内存盘", "Initrd"), report.initrd_ms),
        (tr(locale, "用户空间", "Userspace"), report.userspace_ms),
    ];
    let active_stages: Vec<(&str, u64)> = stages
        .into_iter()
        .filter_map(|(lbl, opt)| opt.map(|ms| (lbl, ms)))
        .collect();

    if !active_stages.is_empty() {
        let phase_flow = gtk4::FlowBox::builder()
            .selection_mode(gtk4::SelectionMode::None)
            .min_children_per_line(2)
            .max_children_per_line(5)
            .column_spacing(8)
            .row_spacing(8)
            .homogeneous(true)
            .hexpand(true)
            .build();
        let denom_ms = report
            .total_ms
            .unwrap_or_else(|| active_stages.iter().map(|(_, m)| *m).sum::<u64>())
            .max(1);

        for (stage_lbl, stage_ms) in &active_stages {
            let pane = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
            pane.add_css_class("nd-tile");

            let hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            let k_lbl = gtk4::Label::new(Some(stage_lbl));
            k_lbl.add_css_class("nd-caption");
            k_lbl.set_halign(gtk4::Align::Start);
            k_lbl.set_hexpand(true);

            let dur_str = format_duration_compact(*stage_ms, locale);
            let v_lbl = gtk4::Label::new(Some(&dur_str));
            v_lbl.add_css_class("nd-metric-sm");
            hdr.append(&k_lbl);
            hdr.append(&v_lbl);

            let pb = gtk4::ProgressBar::new();
            pb.add_css_class("nd-meter");
            pb.add_css_class("secondary");
            pb.update_property(&[gtk4::accessible::Property::Label(stage_lbl)]);
            pb.set_fraction((*stage_ms as f64 / denom_ms as f64).clamp(0.03, 1.0));

            pane.append(&hdr);
            pane.append(&pb);
            phase_flow.insert(&pane, -1);
            if let Some(child) = phase_flow.last_child() {
                child.set_focusable(false);
            }
        }
        container.append(&phase_flow);
    }

    let top_units = select_top_boot_blame_entries(&report.blame_entries, 10);
    if top_units.is_empty() {
        let no_blame = gtk4::Label::new(Some(tr(
            locale,
            "暂无单项启动耗时排名数据。",
            "No individual unit startup blame entries reported.",
        )));
        no_blame.add_css_class("nd-caption");
        no_blame.set_halign(gtk4::Align::Start);
        container.append(&no_blame);
        return;
    }

    let max_ms = top_units
        .iter()
        .map(|e| e.duration_ms)
        .max()
        .unwrap_or(1)
        .max(1);

    let list_box = build_list();
    let blame_disc = build_disclosure(
        tr(
            locale,
            "展开启动耗时前十服务单元",
            "Top 10 Slowest Startup Units",
        ),
        None,
        false,
        &list_box,
    );
    for entry in top_units {
        let row = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        row.add_css_class("nd-row");
        row.add_css_class("compact");

        let top_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let u_lbl = gtk4::Label::new(Some(&entry.unit));
        u_lbl.add_css_class("nd-row-title");
        u_lbl.add_css_class("nd-user-content");
        u_lbl.set_halign(gtk4::Align::Start);
        u_lbl.set_hexpand(true);
        u_lbl.set_tooltip_text(Some(&entry.unit));
        configure_ellipsize(&u_lbl, 42);

        let dur_disp = format_duration_compact(entry.duration_ms, locale);
        let d_lbl = gtk4::Label::new(Some(&dur_disp));
        d_lbl.add_css_class("nd-metric-sm");
        d_lbl.add_css_class("nd-user-content");
        d_lbl.set_tooltip_text(Some(&entry.duration_label));

        let log_btn = make_pill_button(tr(locale, "查看日志", "View Logs"), false);
        log_btn.set_tooltip_text(Some(tr(
            locale,
            "跳转到日志检视器查看该启动单元的系统日志",
            "Jump to journalctl logs for this boot unit",
        )));
        {
            let u = entry.unit.clone();
            let jump_c = Rc::clone(jump_to_logs);
            log_btn.connect_clicked(move |_| jump_c(&u, false));
        }

        let def_btn = build_unit_inspector_button(
            &entry.unit,
            false,
            rt,
            coord,
            tr(locale, "查看定义", "Inspect Unit"),
            locale,
        );

        top_line.append(&u_lbl);
        top_line.append(&d_lbl);
        top_line.append(&log_btn);
        top_line.append(&def_btn);

        let pb = gtk4::ProgressBar::new();
        pb.add_css_class("nd-meter");
        pb.update_property(&[gtk4::accessible::Property::Label(&entry.unit)]);
        if entry.duration_ms >= 5_000 {
            pb.add_css_class("err");
        } else if entry.duration_ms >= 1_000 {
            pb.add_css_class("warn");
        }
        pb.set_fraction((entry.duration_ms as f64 / max_ms as f64).clamp(0.03, 1.0));

        row.append(&top_line);
        row.append(&pb);
        list_box.append(&row);
    }
    container.append(&blame_disc);
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_design::validate_single_language_copy;

    #[test]
    fn systemd_units_and_boot_profiler_copy_pass_single_language_audit() {
        for loc in UiLocale::ALL {
            for state in [
                Some("enabled"),
                Some("enabled-runtime"),
                Some("disabled"),
                Some("masked"),
                Some("static"),
                Some("indirect"),
                Some("unknown"),
                None,
            ] {
                for loaded in [true, false] {
                    let (_, label, _, tip_opt) = enablement_badge_spec(state, loaded, loc);
                    assert_eq!(validate_single_language_copy(loc, label), Ok(()));
                    if let Some(tip) = tip_opt {
                        assert_eq!(validate_single_language_copy(loc, tip), Ok(()));
                    }
                }
            }

            for action in [
                SystemdUnitAction::Start,
                SystemdUnitAction::Restart,
                SystemdUnitAction::Stop,
                SystemdUnitAction::Enable,
                SystemdUnitAction::Disable,
            ] {
                let unit_lbl = localize_systemd_unit_label("NetworkManager.service", loc);
                assert_eq!(validate_single_language_copy(loc, &unit_lbl), Ok(()));

                let toast = format_unit_action_toast(action, &unit_lbl, loc);
                assert_eq!(validate_single_language_copy(loc, &toast), Ok(()));

                for user_scope in [true, false] {
                    let (h, b, a) = build_systemd_confirm_copy(&unit_lbl, user_scope, action, loc);
                    assert_eq!(validate_single_language_copy(loc, &h), Ok(()));
                    assert_eq!(validate_single_language_copy(loc, b), Ok(()));
                    assert_eq!(validate_single_language_copy(loc, a), Ok(()));
                }
            }

            for ms in [Some(518), Some(25_464), Some(643_108), None] {
                let badge = format_boot_total_badge(ms, loc);
                assert_eq!(validate_single_language_copy(loc, &badge), Ok(()));
            }
            for raw_ms in [518, 2_733, 643_108] {
                let dur = format_duration_compact(raw_ms, loc);
                assert_eq!(validate_single_language_copy(loc, &dur), Ok(()));
            }
            let cnt = format_unit_count_badge(42, loc);
            assert_eq!(validate_single_language_copy(loc, &cnt), Ok(()));
        }
    }

    #[test]
    fn boot_blame_selector_prefers_services_over_device_noise() {
        let entries = vec![
            BootBlameEntry {
                duration_ms: 1825,
                duration_label: "1.825s".into(),
                unit: "dev-sda1.device".into(),
            },
            BootBlameEntry {
                duration_ms: 518,
                duration_label: "518ms".into(),
                unit: "docker.service".into(),
            },
            BootBlameEntry {
                duration_ms: 503,
                duration_label: "503ms".into(),
                unit: "NetworkManager.service".into(),
            },
        ];
        let picked = select_top_boot_blame_entries(&entries, 10);
        assert_eq!(picked.len(), 2);
        assert_eq!(picked[0].unit, "docker.service");
        assert_eq!(picked[1].unit, "NetworkManager.service");
    }
}
