//! Domain 9: Notifications & Keybinds (`通知与快捷键` / `Notifications & Keybinds`):
//! - Per-App Notification Regex & Urgency Rules CRUD (`NotificationRuleEngine` + `StateStore`)
//! - Quick Do-Not-Disturb & Clear History IPC controls
//! - Searchable `137+` Visual `<kbd>` Global Keybind Matrix with category filter pills

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gtk4::prelude::*;
use selandia_design::{
    UiLocale as DesignLocale, contains_cjk, tr, validate_single_language_copy,
};
use selandia_ipc::{DaemonRequest, IpcClient, UiLocale};
use selandia_sys::{
    CustomKeybindEntry, NiriAction, NiriKeybind, NotificationRule, NotificationRuleAction,
    NotificationRuleEngine, StateStore, default_state_db_path, load_custom_keybinds,
    parse_niri_keybinds, save_custom_keybinds_validated, search_keybinds, split_command_args,
    validate_custom_keybind_chord,
};

use crate::domains::{
    DomainCoordinator, build_domain_hero, build_section_card, clear_box_children,
    configure_ellipsize, create_domain_scroller, make_pill_button, set_pill_active, set_pointer,
};
use crate::i18n_helpers::{
    localize_keybind_category, localize_keybind_title, localize_keychord_badge,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

fn action_choices(loc: UiLocale) -> [&'static str; 6] {
    [
        tr(loc, "仅收纳至抽屉", "Archive Silently to Drawer"),
        tr(loc, "完全忽略", "Ignore Completely"),
        tr(loc, "覆盖紧急度：低", "Override Urgency: Low"),
        tr(loc, "覆盖紧急度：普通", "Override Urgency: Normal"),
        tr(loc, "覆盖紧急度：紧急", "Override Urgency: Critical"),
        tr(loc, "正常弹窗提醒", "Show Toast Normally"),
    ]
}

fn index_to_rule_action(idx: u32) -> NotificationRuleAction {
    match idx {
        0 => NotificationRuleAction::MuteToDrawer,
        1 => NotificationRuleAction::IgnoreCompletely,
        2 => NotificationRuleAction::OverrideUrgency(0),
        3 => NotificationRuleAction::OverrideUrgency(1),
        4 => NotificationRuleAction::OverrideUrgency(2),
        _ => NotificationRuleAction::ShowNormal,
    }
}

fn rule_action_label(action: NotificationRuleAction, loc: UiLocale) -> &'static str {
    match action {
        NotificationRuleAction::MuteToDrawer => tr(loc, "仅收纳至抽屉", "Archive to Drawer"),
        NotificationRuleAction::IgnoreCompletely => tr(loc, "完全忽略", "Ignore Completely"),
        NotificationRuleAction::OverrideUrgency(0) => tr(loc, "紧急度：低", "Urgency: Low"),
        NotificationRuleAction::OverrideUrgency(1) => tr(loc, "紧急度：普通", "Urgency: Normal"),
        NotificationRuleAction::OverrideUrgency(_) => tr(loc, "紧急度：紧急", "Urgency: Critical"),
        NotificationRuleAction::ShowNormal => tr(loc, "正常弹窗", "Show Toast"),
    }
}

fn localize_rule_title_and_pattern(
    rule: &NotificationRule,
    idx: usize,
    loc: UiLocale,
) -> (String, String) {
    let raw_name = rule.name.trim();
    let title = match loc {
        UiLocale::ZhCn => {
            if !raw_name.is_empty()
                && validate_single_language_copy(DesignLocale::ZhCn, raw_name).is_ok()
            {
                raw_name.to_string()
            } else {
                format!("通知过滤规则 #{:02}", idx + 1)
            }
        }
        UiLocale::EnUs => {
            if !raw_name.is_empty()
                && !contains_cjk(raw_name)
                && validate_single_language_copy(DesignLocale::EnUs, raw_name).is_ok()
            {
                raw_name.to_string()
            } else {
                format!("Notification Rule #{:02}", idx + 1)
            }
        }
    };

    let mut parts = Vec::new();
    if let Some(ref app_re) = rule.app_name_regex
        && !app_re.trim().is_empty()
    {
        let pat = app_re.trim();
        let candidate = if loc.is_zh() {
            format!("应用：{pat}")
        } else {
            format!("App: {pat}")
        };
        if validate_single_language_copy(loc, &candidate).is_ok() {
            parts.push(candidate);
        } else {
            parts.push(tr(loc, "应用正则匹配", "App regex filter").to_string());
        }
    }
    if let Some(ref sum_re) = rule.summary_regex
        && !sum_re.trim().is_empty()
    {
        let pat = sum_re.trim();
        let candidate = if loc.is_zh() {
            format!("标题：{pat}")
        } else {
            format!("Summary: {pat}")
        };
        if validate_single_language_copy(loc, &candidate).is_ok() {
            parts.push(candidate);
        } else {
            parts.push(tr(loc, "标题正则匹配", "Summary regex filter").to_string());
        }
    }
    if let Some(ref body_re) = rule.body_regex
        && !body_re.trim().is_empty()
    {
        parts.push(tr(loc, "正文正则匹配", "Body regex filter").to_string());
    }

    let summary = if parts.is_empty() {
        tr(loc, "全局通知匹配规则", "Global notification match").to_string()
    } else {
        parts.join(" · ")
    };

    let safe_summary = if validate_single_language_copy(loc, &summary).is_ok() {
        summary
    } else {
        tr(loc, "自定义正则匹配已启用", "Custom regex filter configured").to_string()
    };

    (title, safe_summary)
}

fn validate_notification_regex(pattern: &str) -> Result<(), ()> {
    if pattern.is_empty() {
        return Ok(());
    }
    glib::Regex::new(
        pattern,
        glib::RegexCompileFlags::MULTILINE,
        glib::RegexMatchFlags::DEFAULT,
    )
    .map(|_| ())
    .map_err(|_| ())
}

fn persist_notification_rules_with_feedback(
    runtime: &StudioRuntime,
    rules: &[NotificationRule],
    coord: &DomainCoordinator,
    status_lbl: &gtk4::Label,
    success_msg: Option<&'static str>,
    loc: UiLocale,
) {
    if runtime.read_only_mode {
        return;
    }
    let snapshot = rules.to_vec();
    let lock = Arc::clone(&runtime.notif_write_lock);
    let sock = runtime.socket_path.clone();
    let reload_req = runtime.theme_state.borrow().build_reload_theme_request();
    let coord_c = coord.clone();
    let status_c = status_lbl.clone();
    runtime.spawn_on_main(
        async move {
            let _guard = lock.lock().await;
            let mut store = StateStore::open_wal(default_state_db_path()).ok();
            let json_path = NotificationRuleEngine::default_json_path();
            let engine = NotificationRuleEngine::new(snapshot);
            if let Err(err) = engine.save(store.as_mut(), Some(&json_path)) {
                tracing::warn!(?err, "failed saving notification rules");
                return Err(());
            }
            let _ = tokio::time::timeout(
                Duration::from_millis(500),
                IpcClient::send_oneshot(&sock, reload_req),
            )
            .await;
            Ok(())
        },
        move |res| match res {
            Ok(()) => {
                status_c.remove_css_class("error");
                if let Some(msg) = success_msg {
                    status_c.set_text(msg);
                    coord_c.toast(msg);
                }
            }
            Err(()) => {
                let err_msg = tr(
                    loc,
                    "保存通知规则失败，请检查本地存储权限。",
                    "Failed saving notification rules to local store.",
                );
                status_c.add_css_class("error");
                status_c.set_text(err_msg);
                coord_c.toast(err_msg);
            }
        },
    );
}

pub fn build_notifications_keybinds_domain(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
) -> gtk4::ScrolledWindow {
    let loc = runtime.theme_state.borrow().locale;
    let (scroller, page) = create_domain_scroller();

    let hero_badge_txt = if loc.is_zh() {
        format!("{} 项快捷键", initial.keybinds.len())
    } else {
        format!("{} Shortcuts", initial.keybinds.len())
    };
    let (hero, hero_badge) = build_domain_hero(
        tr(loc, "通知管理与快捷键矩阵", "Notifications & Global Shortcuts"),
        tr(loc, "通知与快捷键", "Notifications & Keybinds"),
        tr(
            loc,
            "配置应用级通知过滤与紧急度规则，并通过可视化键帽矩阵检索全部 Niri 全局快捷键。",
            "Configure per-application notification filtering and urgency overrides, and search all Niri global keyboard shortcuts.",
        ),
        &hero_badge_txt,
    );
    page.append(&hero);

    // ========================================================================
    // Card 1: Per-App Notification Regex & Urgency Rules CRUD
    // ========================================================================
    let (rules_card, rules_hdr, rules_body) = build_section_card(
        tr(loc, "应用级通知过滤与紧急度规则", "Per-App Notification Rules"),
        Some(tr(
            loc,
            "按应用名称或通知标题匹配正则，自动静默收纳至抽屉、完全忽略或覆盖通知紧急度。",
            "Match application names or notification summaries by regex to archive silently, ignore completely, or override urgency.",
        )),
    );
    coord.register_card("notif-rules", &scroller, &rules_card);

    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");
    let btn_dnd = make_pill_button(tr(loc, "切换勿扰模式", "Toggle Do Not Disturb"), false);
    if runtime.read_only_mode {
        btn_dnd.set_sensitive(false);
        btn_dnd.set_tooltip_text(Some(ro_tip));
    }
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        btn_dnd.connect_clicked(move |_| {
            if rt.read_only_mode {
                return;
            }
            rt.send_daemon_ipc(DaemonRequest::DoNotDisturbToggle);
            coord_c.toast(tr(loc, "已发送勿扰模式切换指令。", "Toggled Do Not Disturb mode."));
        });
    }
    let btn_clear = make_pill_button(tr(loc, "清空通知历史", "Clear Notifications"), false);
    if runtime.read_only_mode {
        btn_clear.set_sensitive(false);
        btn_clear.set_tooltip_text(Some(ro_tip));
    }
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        btn_clear.connect_clicked(move |_| {
            if rt.read_only_mode {
                return;
            }
            rt.send_daemon_ipc(DaemonRequest::NotificationsClear);
            coord_c.toast(tr(loc, "已清空通知历史记录。", "Cleared notification history."));
        });
    }
    rules_hdr.append(&btn_dnd);
    rules_hdr.append(&btn_clear);

    let rules_state: Rc<RefCell<Vec<NotificationRule>>> =
        Rc::new(RefCell::new(initial.notification_rules.clone()));

    let form_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    form_row.set_hexpand(true);

    let name_entry = gtk4::Entry::builder()
        .placeholder_text(tr(loc, "规则名称（可选）", "Rule name (optional)"))
        .hexpand(true)
        .build();
    name_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "规则名称",
        "Rule name",
    ))]);
    let app_entry = gtk4::Entry::builder()
        .placeholder_text(tr(loc, "应用匹配正则（如：Steam）", "App regex (e.g. Steam)"))
        .hexpand(true)
        .build();
    app_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "应用匹配正则",
        "Application regex",
    ))]);
    let summary_entry = gtk4::Entry::builder()
        .placeholder_text(tr(loc, "标题匹配正则（可选）", "Summary regex (optional)"))
        .hexpand(true)
        .build();
    summary_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "标题匹配正则",
        "Summary regex",
    ))]);

    let action_list = gtk4::StringList::new(&action_choices(loc));
    let action_dd = gtk4::DropDown::new(Some(action_list), gtk4::Expression::NONE);
    action_dd.set_selected(0);
    action_dd.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "匹配后执行动作",
        "Rule action",
    ))]);
    set_pointer(&action_dd);

    let btn_add_rule = make_pill_button(tr(loc, "添加规则", "Add Rule"), true);
    if runtime.read_only_mode {
        name_entry.set_sensitive(false);
        app_entry.set_sensitive(false);
        summary_entry.set_sensitive(false);
        action_dd.set_sensitive(false);
        btn_add_rule.set_sensitive(false);
        name_entry.set_tooltip_text(Some(ro_tip));
        app_entry.set_tooltip_text(Some(ro_tip));
        summary_entry.set_tooltip_text(Some(ro_tip));
        action_dd.set_tooltip_text(Some(ro_tip));
        btn_add_rule.set_tooltip_text(Some(ro_tip));
    }

    form_row.append(&name_entry);
    form_row.append(&app_entry);
    form_row.append(&summary_entry);
    form_row.append(&action_dd);
    form_row.append(&btn_add_rule);
    rules_body.append(&form_row);

    let default_rules_hint = tr(
        loc,
        "规则按顺序自上而下匹配，首条命中的启用规则立即生效。",
        "Rules evaluate top-to-bottom; the first matching enabled rule takes effect.",
    );
    let rules_status_lbl = gtk4::Label::new(Some(default_rules_hint));
    rules_status_lbl.add_css_class("nyx-caption");
    rules_status_lbl.set_halign(gtk4::Align::Start);
    rules_body.append(&rules_status_lbl);

    let rules_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    rules_list_box.set_hexpand(true);
    rules_body.append(&rules_list_box);

    type RebuildRulesFn = Rc<dyn Fn()>;
    let rebuild_slot: Rc<RefCell<Option<RebuildRulesFn>>> = Rc::new(RefCell::new(None));

    let rebuild_rules_fn: RebuildRulesFn = {
        let list_container = rules_list_box.clone();
        let state_ref = Rc::clone(&rules_state);
        let rt_base = runtime.clone();
        let slot_ref = Rc::clone(&rebuild_slot);
        let coord_base = coord.clone();
        let status_base = rules_status_lbl.clone();

        Rc::new(move || {
            clear_box_children(&list_container);
            let snapshot = state_ref.borrow().clone();
            if snapshot.is_empty() {
                let empty_lbl = gtk4::Label::new(Some(tr(
                    loc,
                    "当前暂无自定义通知过滤规则，可在上方输入应用或标题正则快速添加。",
                    "No custom notification rules configured yet. Add an application or summary rule above.",
                )));
                empty_lbl.add_css_class("nyx-caption");
                empty_lbl.set_halign(gtk4::Align::Start);
                list_container.append(&empty_lbl);
                return;
            }

            let total = snapshot.len();
            let ro = rt_base.read_only_mode;
            for (idx, rule) in snapshot.iter().enumerate() {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                row.add_css_class("nyx-stream-row");
                row.set_hexpand(true);

                let sw = gtk4::Switch::new();
                sw.set_active(rule.enabled);
                sw.set_valign(gtk4::Align::Center);
                sw.update_property(&[gtk4::accessible::Property::Label(tr(
                    loc,
                    "启用通知规则",
                    "Enable notification rule",
                ))]);
                set_pointer(&sw);
                if ro {
                    sw.set_sensitive(false);
                    sw.set_tooltip_text(Some(ro_tip));
                }

                let (disp_title, disp_pattern) = localize_rule_title_and_pattern(rule, idx, loc);

                let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                text_col.set_hexpand(true);

                let t_lbl = gtk4::Label::new(Some(&disp_title));
                t_lbl.add_css_class("nyx-nav-title");
                t_lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&t_lbl, 40);

                let p_lbl = gtk4::Label::new(Some(&disp_pattern));
                p_lbl.add_css_class("nyx-caption");
                p_lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&p_lbl, 56);

                text_col.append(&t_lbl);
                text_col.append(&p_lbl);

                let act_badge = gtk4::Label::new(Some(rule_action_label(rule.action, loc)));
                act_badge.add_css_class("nyx-badge");
                act_badge.add_css_class("nyx-badge-accent");
                act_badge.set_valign(gtk4::Align::Center);

                let up_tip = tr(loc, "上移规则优先级", "Move rule up");
                let up_btn = gtk4::Button::from_icon_name("go-up-symbolic");
                up_btn.add_css_class("nyx-icon-btn");
                up_btn.set_valign(gtk4::Align::Center);
                up_btn.set_tooltip_text(Some(if ro { ro_tip } else { up_tip }));
                up_btn.update_property(&[gtk4::accessible::Property::Label(up_tip)]);
                up_btn.set_sensitive(!ro && idx > 0);
                set_pointer(&up_btn);

                let down_tip = tr(loc, "下移规则优先级", "Move rule down");
                let down_btn = gtk4::Button::from_icon_name("go-down-symbolic");
                down_btn.add_css_class("nyx-icon-btn");
                down_btn.set_valign(gtk4::Align::Center);
                down_btn.set_tooltip_text(Some(if ro { ro_tip } else { down_tip }));
                down_btn.update_property(&[gtk4::accessible::Property::Label(down_tip)]);
                down_btn.set_sensitive(!ro && idx + 1 < total);
                set_pointer(&down_btn);

                let del_btn = gtk4::Button::with_label(tr(loc, "删除", "Delete"));
                del_btn.add_css_class("nyx-action-danger");
                del_btn.set_valign(gtk4::Align::Center);
                del_btn.update_property(&[gtk4::accessible::Property::Label(tr(
                    loc,
                    "删除通知规则",
                    "Delete notification rule",
                ))]);
                set_pointer(&del_btn);
                if ro {
                    del_btn.set_sensitive(false);
                    del_btn.set_tooltip_text(Some(ro_tip));
                }

                let rule_id_toggle = rule.id.clone();
                let st_toggle = Rc::clone(&state_ref);
                let rt_toggle = rt_base.clone();
                let coord_toggle = coord_base.clone();
                let status_toggle = status_base.clone();
                sw.connect_state_set(move |_, enabled| {
                    if rt_toggle.read_only_mode {
                        return glib::Propagation::Stop;
                    }
                    {
                        let mut list = st_toggle.borrow_mut();
                        if let Some(target) = list.iter_mut().find(|r| r.id == rule_id_toggle) {
                            target.enabled = enabled;
                        }
                    }
                    let current = st_toggle.borrow();
                    persist_notification_rules_with_feedback(
                        &rt_toggle,
                        &current,
                        &coord_toggle,
                        &status_toggle,
                        None,
                        loc,
                    );
                    glib::Propagation::Proceed
                });

                let rule_id_up = rule.id.clone();
                let st_up = Rc::clone(&state_ref);
                let rt_up = rt_base.clone();
                let slot_up = Rc::clone(&slot_ref);
                let coord_up = coord_base.clone();
                let status_up = status_base.clone();
                up_btn.connect_clicked(move |_| {
                    if rt_up.read_only_mode {
                        return;
                    }
                    let moved = {
                        let mut list = st_up.borrow_mut();
                        if let Some(pos) = list.iter().position(|r| r.id == rule_id_up)
                            && pos > 0
                        {
                            list.swap(pos, pos - 1);
                            true
                        } else {
                            false
                        }
                    };
                    if moved {
                        {
                            let current = st_up.borrow();
                            persist_notification_rules_with_feedback(
                                &rt_up,
                                &current,
                                &coord_up,
                                &status_up,
                                Some(tr(
                                    loc,
                                    "已上移通知规则优先级。",
                                    "Moved notification rule higher in priority.",
                                )),
                                loc,
                            );
                        }
                        if let Some(ref cb) = *slot_up.borrow() {
                            cb();
                        }
                    }
                });

                let rule_id_down = rule.id.clone();
                let st_down = Rc::clone(&state_ref);
                let rt_down = rt_base.clone();
                let slot_down = Rc::clone(&slot_ref);
                let coord_down = coord_base.clone();
                let status_down = status_base.clone();
                down_btn.connect_clicked(move |_| {
                    if rt_down.read_only_mode {
                        return;
                    }
                    let moved = {
                        let mut list = st_down.borrow_mut();
                        if let Some(pos) = list.iter().position(|r| r.id == rule_id_down)
                            && pos + 1 < list.len()
                        {
                            list.swap(pos, pos + 1);
                            true
                        } else {
                            false
                        }
                    };
                    if moved {
                        {
                            let current = st_down.borrow();
                            persist_notification_rules_with_feedback(
                                &rt_down,
                                &current,
                                &coord_down,
                                &status_down,
                                Some(tr(
                                    loc,
                                    "已下移通知规则优先级。",
                                    "Moved notification rule lower in priority.",
                                )),
                                loc,
                            );
                        }
                        if let Some(ref cb) = *slot_down.borrow() {
                            cb();
                        }
                    }
                });

                let rule_id_del = rule.id.clone();
                let st_del = Rc::clone(&state_ref);
                let rt_del = rt_base.clone();
                let slot_del = Rc::clone(&slot_ref);
                let coord_del = coord_base.clone();
                let status_del = status_base.clone();
                del_btn.connect_clicked(move |_| {
                    if rt_del.read_only_mode {
                        return;
                    }
                    {
                        let mut list = st_del.borrow_mut();
                        list.retain(|r| r.id != rule_id_del);
                    }
                    {
                        let current = st_del.borrow();
                        persist_notification_rules_with_feedback(
                            &rt_del,
                            &current,
                            &coord_del,
                            &status_del,
                            Some(tr(
                                loc,
                                "已删除通知过滤规则。",
                                "Deleted notification rule.",
                            )),
                            loc,
                        );
                    }
                    if let Some(ref cb) = *slot_del.borrow() {
                        cb();
                    }
                });

                row.append(&sw);
                row.append(&text_col);
                row.append(&act_badge);
                row.append(&up_btn);
                row.append(&down_btn);
                row.append(&del_btn);
                list_container.append(&row);
            }
        })
    };
    *rebuild_slot.borrow_mut() = Some(Rc::clone(&rebuild_rules_fn));
    rebuild_rules_fn();

    {
        let ae_v = app_entry.clone();
        let se_v = summary_entry.clone();
        let btn_v = btn_add_rule.clone();
        let status_v = rules_status_lbl.clone();
        let ro_v = runtime.read_only_mode;
        let validate_inputs: Rc<dyn Fn()> = Rc::new(move || {
            let app_txt = ae_v.text();
            let sum_txt = se_v.text();
            let app_pat = app_txt.trim();
            let sum_pat = sum_txt.trim();
            let app_ok = validate_notification_regex(app_pat).is_ok();
            let sum_ok = validate_notification_regex(sum_pat).is_ok();

            if app_ok {
                ae_v.remove_css_class("error");
            } else {
                ae_v.add_css_class("error");
            }
            if sum_ok {
                se_v.remove_css_class("error");
            } else {
                se_v.add_css_class("error");
            }

            if !app_ok || !sum_ok {
                status_v.add_css_class("error");
                status_v.set_text(tr(
                    loc,
                    "正则表达式语法无效，请检查括号与转义符后重试。",
                    "Invalid regular expression syntax; check brackets and escapes.",
                ));
                btn_v.set_sensitive(false);
            } else {
                status_v.remove_css_class("error");
                status_v.set_text(default_rules_hint);
                btn_v.set_sensitive(!ro_v && (!app_pat.is_empty() || !sum_pat.is_empty()));
            }
        });
        validate_inputs();
        {
            let v = Rc::clone(&validate_inputs);
            app_entry.connect_changed(move |_| v());
        }
        {
            let v = Rc::clone(&validate_inputs);
            summary_entry.connect_changed(move |_| v());
        }
    }

    for entry in [&name_entry, &app_entry, &summary_entry] {
        let btn_act = btn_add_rule.clone();
        entry.connect_activate(move |_| {
            if btn_act.is_sensitive() {
                btn_act.emit_clicked();
            }
        });
    }

    {
        let st_add = Rc::clone(&rules_state);
        let rt_add = runtime.clone();
        let rebuild_c = Rc::clone(&rebuild_rules_fn);
        let ne = name_entry;
        let ae = app_entry;
        let se = summary_entry;
        let dd = action_dd;
        let status_c = rules_status_lbl;
        let coord_add = coord.clone();

        btn_add_rule.connect_clicked(move |_| {
            if rt_add.read_only_mode {
                return;
            }
            let app_pat = ae.text().trim().to_string();
            let sum_pat = se.text().trim().to_string();
            if app_pat.is_empty() && sum_pat.is_empty() {
                status_c.add_css_class("error");
                status_c.set_text(tr(
                    loc,
                    "请至少填写应用匹配正则或标题匹配正则中的一项。",
                    "Please enter at least an application regex or summary regex.",
                ));
                return;
            }
            if validate_notification_regex(&app_pat).is_err()
                || validate_notification_regex(&sum_pat).is_err()
            {
                status_c.add_css_class("error");
                status_c.set_text(tr(
                    loc,
                    "正则表达式语法无效，请检查括号与转义符后重试。",
                    "Invalid regular expression syntax; check brackets and escapes.",
                ));
                return;
            }
            let ts = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_millis());
            let raw_title = ne.text().trim().to_string();
            let next_idx = st_add.borrow().len() + 1;
            let rule_name = if !raw_title.is_empty() {
                raw_title
            } else if loc.is_zh() {
                format!("通知过滤规则 #{next_idx:02}")
            } else {
                format!("Notification Rule #{next_idx:02}")
            };

            let new_rule = NotificationRule {
                id: format!("rule-{ts}"),
                name: rule_name,
                enabled: true,
                app_name_regex: (!app_pat.is_empty()).then_some(app_pat),
                summary_regex: (!sum_pat.is_empty()).then_some(sum_pat),
                body_regex: None,
                category_regex: None,
                desktop_entry_regex: None,
                urgency_regex: None,
                action: index_to_rule_action(dd.selected()),
            };

            {
                let mut list = st_add.borrow_mut();
                list.push(new_rule);
                persist_notification_rules_with_feedback(
                    &rt_add,
                    &list,
                    &coord_add,
                    &status_c,
                    Some(tr(
                        loc,
                        "已保存新通知过滤规则并写入本地数据库。",
                        "Saved notification rule to persistent store.",
                    )),
                    loc,
                );
            }
            ne.set_text("");
            ae.set_text("");
            se.set_text("");
            rebuild_c();
        });
    }

    page.append(&rules_card);

    // ========================================================================
    // Card 2: Searchable `137+` Visual `<kbd>` Global Keybind Matrix
    // ========================================================================
    let (kb_card, kb_hdr, kb_body) = build_section_card(
        tr(loc, "全局快捷键可视化速查矩阵", "Visual Global Keybind Matrix"),
        Some(tr(
            loc,
            "实时解析 config.kdl 及所有模块化绑定文件，支持按按键组合、动作说明与分类即时检索。",
            "Live-parsed from config.kdl and modular keybind files; filter instantaneously by chord, action, or category.",
        )),
    );
    coord.register_card("keybinds-table", &scroller, &kb_card);

    let kb_count_badge = gtk4::Label::new(Some(&hero_badge_txt));
    kb_count_badge.add_css_class("nyx-badge");
    kb_count_badge.add_css_class("nyx-tabular");
    kb_hdr.append(&kb_count_badge);

    // Collapsible Custom Keybind Manager (`conf/local.kdl`)
    let niri_root_cfg = runtime.niri_root_config.clone();
    let niri_dir = niri_root_cfg
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    let custom_binds_state: Rc<RefCell<Vec<CustomKeybindEntry>>> =
        Rc::new(RefCell::new(load_custom_keybinds(&niri_dir)));
    let custom_save_busy = Rc::new(Cell::new(false));

    let custom_expander = gtk4::Expander::builder()
        .label(tr(loc, "管理自定义快捷键", "Manage Custom Keybinds"))
        .expanded(false)
        .hexpand(true)
        .build();
    set_pointer(&custom_expander);

    let custom_panel = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    custom_panel.add_css_class("nyx-subcard");

    let custom_form_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    custom_form_row.set_hexpand(true);

    let custom_chord_entry = gtk4::Entry::builder()
        .placeholder_text(tr(
            loc,
            "按键组合（如：Mod+Shift+T）",
            "Chord (e.g. Mod+Shift+T)",
        ))
        .width_chars(18)
        .build();
    custom_chord_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "自定义按键组合",
        "Custom key chord",
    ))]);

    let custom_cmd_entry = gtk4::Entry::builder()
        .placeholder_text(tr(
            loc,
            "启动命令（如：alacritty）",
            "Command (e.g. alacritty)",
        ))
        .hexpand(true)
        .build();
    custom_cmd_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "自定义启动命令",
        "Custom launch command",
    ))]);

    let custom_title_entry = gtk4::Entry::builder()
        .placeholder_text(tr(loc, "快捷键说明（可选）", "Title (optional)"))
        .hexpand(true)
        .build();
    custom_title_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "自定义快捷键说明",
        "Custom shortcut title",
    ))]);

    let custom_lock_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let custom_lock_lbl = gtk4::Label::new(Some(tr(loc, "锁屏可用", "Allow Locked")));
    custom_lock_lbl.add_css_class("nyx-caption");
    let custom_lock_switch = gtk4::Switch::builder()
        .active(false)
        .valign(gtk4::Align::Center)
        .build();
    custom_lock_switch.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        custom_lock_lbl.upcast_ref(),
    ])]);
    custom_lock_switch.set_tooltip_text(Some(tr(
        loc,
        "允许在锁屏状态下触发此自定义快捷键",
        "Allow triggering this custom keybind while the screen is locked",
    )));
    set_pointer(&custom_lock_switch);
    custom_lock_box.append(&custom_lock_lbl);
    custom_lock_box.append(&custom_lock_switch);

    let btn_save_custom = make_pill_button(tr(loc, "校验并保存", "Validate & Save"), true);
    if runtime.read_only_mode {
        custom_chord_entry.set_sensitive(false);
        custom_cmd_entry.set_sensitive(false);
        custom_title_entry.set_sensitive(false);
        custom_lock_switch.set_sensitive(false);
        btn_save_custom.set_sensitive(false);
        custom_chord_entry.set_tooltip_text(Some(ro_tip));
        custom_cmd_entry.set_tooltip_text(Some(ro_tip));
        custom_title_entry.set_tooltip_text(Some(ro_tip));
        custom_lock_switch.set_tooltip_text(Some(ro_tip));
        btn_save_custom.set_tooltip_text(Some(ro_tip));
    }

    custom_form_row.append(&custom_chord_entry);
    custom_form_row.append(&custom_cmd_entry);
    custom_form_row.append(&custom_title_entry);
    custom_form_row.append(&custom_lock_box);
    custom_form_row.append(&btn_save_custom);
    custom_panel.append(&custom_form_row);

    let default_custom_hint = tr(
        loc,
        "写入 local.kdl 前将自动执行 Niri 配置语法校验，不会影响既有快捷键。",
        "Validated against Niri config syntax before saving to local.kdl; existing shortcuts stay intact.",
    );
    let custom_status_lbl = gtk4::Label::new(Some(default_custom_hint));
    custom_status_lbl.add_css_class("nyx-caption");
    custom_status_lbl.set_halign(gtk4::Align::Start);
    custom_status_lbl.set_wrap(true);
    custom_panel.append(&custom_status_lbl);

    let custom_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    custom_list_box.set_hexpand(true);
    custom_panel.append(&custom_list_box);

    custom_expander.set_child(Some(&custom_panel));
    kb_body.append(&custom_expander);

    let kb_search = gtk4::SearchEntry::builder()
        .placeholder_text(tr(
            loc,
            "搜索快捷键或功能（如：Mod+Space、截图、工作区、Alacritty）",
            "Search key chord or action (e.g. Mod+Space, screenshot, workspace, Alacritty)",
        ))
        .hexpand(true)
        .build();
    kb_search.set_search_delay(160);
    kb_search.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "搜索全局快捷键",
        "Search global keybinds",
    ))]);
    kb_body.append(&kb_search);

    let cat_pills_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .max_children_per_line(8)
        .column_spacing(6)
        .row_spacing(6)
        .build();
    kb_body.append(&cat_pills_flow);

    type CatButtonsState = Rc<RefCell<Vec<(Option<String>, gtk4::Button)>>>;
    let selected_cat: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let cat_buttons_state: CatButtonsState = Rc::new(RefCell::new(Vec::new()));

    let kb_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(340)
        .max_content_height(460)
        .hexpand(true)
        .build();
    let kb_rows_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    kb_rows_box.set_hexpand(true);
    kb_scroll.set_child(Some(&kb_rows_box));
    kb_body.append(&kb_scroll);

    let all_binds_state: Rc<RefCell<Vec<NiriKeybind>>> =
        Rc::new(RefCell::new(initial.keybinds.clone()));

    let refresh_keybinds_fn: Rc<dyn Fn()> = {
        let binds_ref = Rc::clone(&all_binds_state);
        let search_w = kb_search.clone();
        let cat_ref = Rc::clone(&selected_cat);
        let rows_container = kb_rows_box;
        let count_lbl = kb_count_badge;
        let hero_lbl = hero_badge;

        Rc::new(move || {
            clear_box_children(&rows_container);
            let binds_guard = binds_ref.borrow();
            let q = search_w.text();
            let q_trim = q.trim();
            let active_cat = cat_ref.borrow().clone();

            // Match against both raw NiriKeybind fields and localized title/category
            let q_lower = q_trim.to_lowercase();
            let base_hits: Vec<&NiriKeybind> = if q_trim.is_empty() {
                binds_guard.iter().collect()
            } else {
                let raw_matched = search_keybinds(&binds_guard, q_trim);
                binds_guard
                    .iter()
                    .filter(|kb| {
                        raw_matched.iter().any(|m| std::ptr::eq(*m, *kb))
                            || localize_keybind_title(kb, loc)
                                .to_lowercase()
                                .contains(&q_lower)
                            || localize_keybind_category(&kb.category, loc)
                                .to_lowercase()
                                .contains(&q_lower)
                    })
                    .collect()
            };

            let filtered: Vec<&NiriKeybind> = base_hits
                .into_iter()
                .filter(|kb| match active_cat {
                    Some(ref wanted) => &localize_keybind_category(&kb.category, loc) == wanted,
                    None => true,
                })
                .collect();

            let badge_str = if loc.is_zh() {
                format!("{} / {} 项快捷键", filtered.len(), binds_guard.len())
            } else {
                format!("{} / {} Shortcuts", filtered.len(), binds_guard.len())
            };
            count_lbl.set_text(&badge_str);
            hero_lbl.set_text(&badge_str);

            if filtered.is_empty() {
                let empty = gtk4::Label::new(Some(tr(
                    loc,
                    "未找到匹配的快捷键组合，请尝试更换搜索词或切换分类。",
                    "No matching keyboard shortcuts found. Try another search query or category.",
                )));
                empty.add_css_class("nyx-caption");
                empty.set_halign(gtk4::Align::Start);
                rows_container.append(&empty);
                return;
            }

            for kb in filtered.into_iter().take(240) {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                row.add_css_class("nyx-stream-row");
                row.set_hexpand(true);

                let chord_txt = localize_keychord_badge(&kb.chord, loc);
                let kbd_lbl = gtk4::Label::new(Some(&chord_txt));
                kbd_lbl.add_css_class("nyx-kbd");
                kbd_lbl.add_css_class("nyx-tabular");
                kbd_lbl.set_valign(gtk4::Align::Center);

                let title_txt = localize_keybind_title(kb, loc);
                let title_lbl = gtk4::Label::new(Some(&title_txt));
                title_lbl.add_css_class("nyx-nav-title");
                title_lbl.set_halign(gtk4::Align::Start);
                title_lbl.set_hexpand(true);
                configure_ellipsize(&title_lbl, 46);

                row.append(&kbd_lbl);
                row.append(&title_lbl);

                if kb.allow_when_locked {
                    let lock_badge =
                        gtk4::Label::new(Some(tr(loc, "锁屏可用", "Allowed Locked")));
                    lock_badge.add_css_class("nyx-badge");
                    lock_badge.add_css_class("nyx-badge-ok");
                    lock_badge.set_valign(gtk4::Align::Center);
                    row.append(&lock_badge);
                }

                let cat_badge =
                    gtk4::Label::new(Some(&localize_keybind_category(&kb.category, loc)));
                cat_badge.add_css_class("nyx-badge");
                cat_badge.set_valign(gtk4::Align::Center);
                row.append(&cat_badge);

                let fname = kb
                    .source_file
                    .file_name()
                    .and_then(|s| s.to_str())
                    .filter(|s| s.ends_with(".kdl"))
                    .unwrap_or("binds.kdl");
                let src_badge = gtk4::Label::new(Some(&format!("{fname} #{}", kb.line)));
                src_badge.add_css_class("nyx-caption");
                src_badge.add_css_class("nyx-tabular");
                src_badge.set_valign(gtk4::Align::Center);
                row.append(&src_badge);

                rows_container.append(&row);
            }
        })
    };

    let rebuild_cat_pills_fn: Rc<dyn Fn()> = {
        let binds_ref = Rc::clone(&all_binds_state);
        let flow_w = cat_pills_flow.clone();
        let sel_ref = Rc::clone(&selected_cat);
        let btns_ref = Rc::clone(&cat_buttons_state);
        let rf_ref = Rc::clone(&refresh_keybinds_fn);

        Rc::new(move || {
            while let Some(child) = flow_w.first_child() {
                flow_w.remove(&child);
            }
            btns_ref.borrow_mut().clear();

            let mut cat_labels: Vec<String> = Vec::new();
            for kb in binds_ref.borrow().iter() {
                let lbl = localize_keybind_category(&kb.category, loc);
                if !cat_labels.contains(&lbl) {
                    cat_labels.push(lbl);
                }
            }

            {
                let mut cur_sel = sel_ref.borrow_mut();
                if let Some(ref active) = *cur_sel
                    && !cat_labels.contains(active)
                {
                    *cur_sel = None;
                }
            }

            let cur_active = sel_ref.borrow().clone();
            let all_cat_btn =
                make_pill_button(tr(loc, "全部分类", "All Categories"), cur_active.is_none());
            flow_w.insert(&all_cat_btn, -1);
            btns_ref.borrow_mut().push((None, all_cat_btn));

            for cat_lbl in &cat_labels {
                let active = cur_active.as_deref() == Some(cat_lbl.as_str());
                let b = make_pill_button(cat_lbl, active);
                flow_w.insert(&b, -1);
                btns_ref.borrow_mut().push((Some(cat_lbl.clone()), b));
            }

            let mut flow_child = flow_w.first_child();
            while let Some(child) = flow_child {
                child.set_focusable(false);
                flow_child = child.next_sibling();
            }

            let snapshot_btns = btns_ref.borrow().clone();
            for (cat_opt, btn) in snapshot_btns {
                let chosen = cat_opt;
                let sel_c = Rc::clone(&sel_ref);
                let btns_c = Rc::clone(&btns_ref);
                let rf_c = Rc::clone(&rf_ref);
                btn.connect_clicked(move |_| {
                    *sel_c.borrow_mut() = chosen.clone();
                    for (opt_k, b) in btns_c.borrow().iter() {
                        set_pill_active(b, *opt_k == chosen);
                    }
                    rf_c();
                });
            }
        })
    };

    rebuild_cat_pills_fn();
    refresh_keybinds_fn();

    type RebuildCustomRowsFn = Rc<dyn Fn()>;
    let custom_rows_slot: Rc<RefCell<Option<RebuildCustomRowsFn>>> = Rc::new(RefCell::new(None));

    let rebuild_custom_rows_fn: RebuildCustomRowsFn = {
        let list_w = custom_list_box.clone();
        let custom_ref = Rc::clone(&custom_binds_state);
        let rt_base = runtime.clone();
        let coord_base = coord.clone();
        let status_base = custom_status_lbl.clone();
        let busy_base = Rc::clone(&custom_save_busy);
        let save_btn_base = btn_save_custom.clone();
        let all_binds_base = Rc::clone(&all_binds_state);
        let pills_base = Rc::clone(&rebuild_cat_pills_fn);
        let refresh_base = Rc::clone(&refresh_keybinds_fn);
        let slot_base = Rc::clone(&custom_rows_slot);
        let niri_dir_base = niri_dir.clone();
        let niri_root_base = niri_root_cfg.clone();

        Rc::new(move || {
            clear_box_children(&list_w);
            let snapshot = custom_ref.borrow().clone();
            if snapshot.is_empty() {
                let empty_lbl = gtk4::Label::new(Some(tr(
                    loc,
                    "当前尚未保存自定义快捷键，可在上方输入组合键与命令后点击校验并保存。",
                    "No custom keybinds saved yet. Enter a chord and command above, then click Validate & Save.",
                )));
                empty_lbl.add_css_class("nyx-caption");
                empty_lbl.set_halign(gtk4::Align::Start);
                list_w.append(&empty_lbl);
                return;
            }

            let ro = rt_base.read_only_mode;
            let is_busy = busy_base.get();
            for entry in snapshot {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                row.add_css_class("nyx-stream-row");
                row.set_hexpand(true);

                let kbd_lbl = gtk4::Label::new(Some(&entry.chord));
                kbd_lbl.add_css_class("nyx-kbd");
                kbd_lbl.add_css_class("nyx-tabular");
                kbd_lbl.add_css_class("nyx-user-content");
                kbd_lbl.set_valign(gtk4::Align::Center);
                row.append(&kbd_lbl);

                let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                text_col.set_hexpand(true);

                if !entry.title.trim().is_empty() {
                    let t_lbl = gtk4::Label::new(Some(entry.title.trim()));
                    t_lbl.add_css_class("nyx-nav-title");
                    t_lbl.add_css_class("nyx-user-content");
                    t_lbl.set_halign(gtk4::Align::Start);
                    configure_ellipsize(&t_lbl, 36);
                    text_col.append(&t_lbl);
                }

                let cmd_text = entry.command.join(" ");
                let cmd_lbl = gtk4::Label::new(Some(&cmd_text));
                cmd_lbl.add_css_class("nyx-caption");
                cmd_lbl.add_css_class("nyx-tabular");
                cmd_lbl.add_css_class("nyx-user-content");
                cmd_lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&cmd_lbl, 52);
                text_col.append(&cmd_lbl);
                row.append(&text_col);

                if entry.allow_when_locked {
                    let lock_badge =
                        gtk4::Label::new(Some(tr(loc, "锁屏可用", "Allowed Locked")));
                    lock_badge.add_css_class("nyx-badge");
                    lock_badge.add_css_class("nyx-badge-ok");
                    lock_badge.set_valign(gtk4::Align::Center);
                    row.append(&lock_badge);
                }

                let del_btn = gtk4::Button::with_label(tr(loc, "删除", "Delete"));
                del_btn.add_css_class("nyx-action-danger");
                del_btn.set_valign(gtk4::Align::Center);
                del_btn.update_property(&[gtk4::accessible::Property::Label(tr(
                    loc,
                    "删除自定义快捷键",
                    "Delete custom keybind",
                ))]);
                set_pointer(&del_btn);
                if ro || is_busy {
                    del_btn.set_sensitive(false);
                    if ro {
                        del_btn.set_tooltip_text(Some(ro_tip));
                    }
                }

                let chord_del = entry.chord.clone();
                let rt_del = rt_base.clone();
                let coord_del = coord_base.clone();
                let custom_del = Rc::clone(&custom_ref);
                let busy_del = Rc::clone(&busy_base);
                let save_del = save_btn_base.clone();
                let status_del = status_base.clone();
                let all_binds_del = Rc::clone(&all_binds_base);
                let pills_del = Rc::clone(&pills_base);
                let refresh_del = Rc::clone(&refresh_base);
                let slot_del = Rc::clone(&slot_base);
                let dir_del = niri_dir_base.clone();
                let root_del = niri_root_base.clone();

                del_btn.connect_clicked(move |_| {
                    if rt_del.read_only_mode || busy_del.get() {
                        return;
                    }
                    let mut next_entries = custom_del.borrow().clone();
                    next_entries.retain(|item| item.chord != chord_del);
                    busy_del.set(true);
                    save_del.set_sensitive(false);
                    if let Some(ref cb) = *slot_del.borrow() {
                        cb();
                    }
                    status_del.remove_css_class("error");
                    status_del.set_text(tr(
                        loc,
                        "正在校验并更新 local.kdl…",
                        "Validating and updating local.kdl…",
                    ));

                    let next_bg = next_entries.clone();
                    let dir_bg = dir_del.clone();
                    let root_bg = root_del.clone();
                    let niri_client = rt_del.niri.clone();

                    let coord_done = coord_del.clone();
                    let custom_done = Rc::clone(&custom_del);
                    let busy_done = Rc::clone(&busy_del);
                    let save_done = save_del.clone();
                    let status_done = status_del.clone();
                    let all_binds_done = Rc::clone(&all_binds_del);
                    let pills_done = Rc::clone(&pills_del);
                    let refresh_done = Rc::clone(&refresh_del);
                    let slot_done = Rc::clone(&slot_del);
                    let rt_done = rt_del.clone();

                    coord_del.spawn_scoped(
                        &rt_del,
                        async move {
                            save_custom_keybinds_validated(&dir_bg, &next_bg)
                                .await
                                .map_err(|e| e.to_string())?;
                            let reloaded = tokio::task::spawn_blocking(move || {
                                parse_niri_keybinds(&root_bg).ok()
                            })
                            .await
                            .ok()
                            .flatten();
                            if let Some(client) = niri_client {
                                let _ = client
                                    .action(NiriAction::LoadConfigFile { path: None })
                                    .await;
                            }
                            Ok::<(Vec<CustomKeybindEntry>, Option<Vec<NiriKeybind>>), String>((
                                next_bg, reloaded,
                            ))
                        },
                        move |res| {
                            busy_done.set(false);
                            save_done.set_sensitive(!rt_done.read_only_mode);
                            match res {
                                Ok((saved_entries, reloaded_opt)) => {
                                    *custom_done.borrow_mut() = saved_entries;
                                    if let Some(reloaded) = reloaded_opt {
                                        *all_binds_done.borrow_mut() = reloaded;
                                    }
                                    status_done.remove_css_class("error");
                                    let msg = tr(
                                        loc,
                                        "已删除自定义快捷键并更新 Niri 配置。",
                                        "Deleted custom keybind and updated Niri config.",
                                    );
                                    status_done.set_text(msg);
                                    coord_done.toast(msg);
                                    if let Some(ref cb) = *slot_done.borrow() {
                                        cb();
                                    }
                                    pills_done();
                                    refresh_done();
                                }
                                Err(err) => {
                                    status_done.add_css_class("error");
                                    let err_msg = match loc {
                                        UiLocale::ZhCn => {
                                            "删除自定义快捷键失败，已保留原有 local.kdl。"
                                        }
                                        UiLocale::EnUs => {
                                            "Failed to remove custom keybind; local.kdl unchanged."
                                        }
                                    };
                                    status_done.set_text(err_msg);
                                    coord_done.toast(&match loc {
                                        UiLocale::ZhCn => err_msg.to_string(),
                                        UiLocale::EnUs => format!("{err_msg} ({err})"),
                                    });
                                    if let Some(ref cb) = *slot_done.borrow() {
                                        cb();
                                    }
                                }
                            }
                        },
                    );
                });

                row.append(&del_btn);
                list_w.append(&row);
            }
        })
    };
    *custom_rows_slot.borrow_mut() = Some(Rc::clone(&rebuild_custom_rows_fn));
    rebuild_custom_rows_fn();

    for entry in [&custom_chord_entry, &custom_cmd_entry, &custom_title_entry] {
        let save_act = btn_save_custom.clone();
        entry.connect_activate(move |_| {
            if save_act.is_sensitive() {
                save_act.emit_clicked();
            }
        });
    }

    {
        let rt_save = runtime.clone();
        let coord_save = coord.clone();
        let custom_ref = Rc::clone(&custom_binds_state);
        let busy_ref = Rc::clone(&custom_save_busy);
        let ce = custom_chord_entry;
        let cmde = custom_cmd_entry;
        let te = custom_title_entry;
        let lsw = custom_lock_switch;
        let status_s = custom_status_lbl;
        let btn_s = btn_save_custom.clone();
        let all_binds_s = Rc::clone(&all_binds_state);
        let pills_s = Rc::clone(&rebuild_cat_pills_fn);
        let refresh_s = Rc::clone(&refresh_keybinds_fn);
        let rows_s = Rc::clone(&rebuild_custom_rows_fn);
        let dir_s = niri_dir;
        let root_s = niri_root_cfg;

        btn_save_custom.connect_clicked(move |_| {
            if rt_save.read_only_mode || busy_ref.get() {
                return;
            }
            ce.remove_css_class("error");
            cmde.remove_css_class("error");

            let raw_chord = ce.text().trim().to_string();
            let chord = match validate_custom_keybind_chord(&raw_chord) {
                Ok(c) => c,
                Err(_) => {
                    ce.add_css_class("error");
                    status_s.add_css_class("error");
                    let msg = tr(
                        loc,
                        "按键组合格式无效，请使用如 Mod+Shift+T 的按键组合且勿包含空格或引号。",
                        "Invalid key chord; use '+'-separated key tokens (e.g. Mod+Shift+T) without spaces or quotes.",
                    );
                    status_s.set_text(msg);
                    coord_save.toast(msg);
                    return;
                }
            };

            let raw_cmd = cmde.text().trim().to_string();
            let command = match split_command_args(&raw_cmd) {
                Ok(argv) => argv,
                Err(_) => {
                    cmde.add_css_class("error");
                    status_s.add_css_class("error");
                    let msg = tr(
                        loc,
                        "启动命令不能为空，且引号须成对闭合。",
                        "Command cannot be empty and any quotes must be properly closed.",
                    );
                    status_s.set_text(msg);
                    coord_save.toast(msg);
                    return;
                }
            };

            let title = te.text().trim().to_string();
            let allow_when_locked = lsw.is_active();
            let new_entry = CustomKeybindEntry {
                chord: chord.clone(),
                command,
                allow_when_locked,
                title,
            };

            let mut next_entries = custom_ref.borrow().clone();
            if let Some(existing) = next_entries.iter_mut().find(|e| e.chord == chord) {
                *existing = new_entry;
            } else {
                next_entries.push(new_entry);
            }

            busy_ref.set(true);
            btn_s.set_sensitive(false);
            rows_s();
            status_s.remove_css_class("error");
            status_s.set_text(tr(
                loc,
                "正在执行 Niri 配置语法校验并写入 local.kdl…",
                "Validating Niri configuration and writing local.kdl…",
            ));

            let next_bg = next_entries.clone();
            let dir_bg = dir_s.clone();
            let root_bg = root_s.clone();
            let niri_client = rt_save.niri.clone();

            let coord_done = coord_save.clone();
            let custom_done = Rc::clone(&custom_ref);
            let busy_done = Rc::clone(&busy_ref);
            let btn_done = btn_s.clone();
            let status_done = status_s.clone();
            let all_binds_done = Rc::clone(&all_binds_s);
            let pills_done = Rc::clone(&pills_s);
            let refresh_done = Rc::clone(&refresh_s);
            let rows_done = Rc::clone(&rows_s);
            let ce_done = ce.clone();
            let cmde_done = cmde.clone();
            let te_done = te.clone();
            let lsw_done = lsw.clone();
            let rt_done = rt_save.clone();

            coord_save.spawn_scoped(
                &rt_save,
                async move {
                    save_custom_keybinds_validated(&dir_bg, &next_bg)
                        .await
                        .map_err(|e| e.to_string())?;
                    let reloaded = tokio::task::spawn_blocking(move || {
                        parse_niri_keybinds(&root_bg).ok()
                    })
                    .await
                    .ok()
                    .flatten();
                    if let Some(client) = niri_client {
                        let _ = client
                            .action(NiriAction::LoadConfigFile { path: None })
                            .await;
                    }
                    Ok::<(Vec<CustomKeybindEntry>, Option<Vec<NiriKeybind>>), String>((
                        next_bg, reloaded,
                    ))
                },
                move |res| {
                    busy_done.set(false);
                    btn_done.set_sensitive(!rt_done.read_only_mode);
                    match res {
                        Ok((saved_entries, reloaded_opt)) => {
                            *custom_done.borrow_mut() = saved_entries;
                            if let Some(reloaded) = reloaded_opt {
                                *all_binds_done.borrow_mut() = reloaded;
                            }
                            ce_done.set_text("");
                            cmde_done.set_text("");
                            te_done.set_text("");
                            lsw_done.set_active(false);
                            status_done.remove_css_class("error");
                            let msg = tr(
                                loc,
                                "自定义快捷键已通过 Niri 配置校验并保存至 local.kdl。",
                                "Custom keybind validated and saved to local.kdl.",
                            );
                            status_done.set_text(msg);
                            coord_done.toast(msg);
                            rows_done();
                            pills_done();
                            refresh_done();
                        }
                        Err(err) => {
                            status_done.add_css_class("error");
                            let err_msg = tr(
                                loc,
                                "Niri 配置校验失败，已拦截写入并保留原有 local.kdl。",
                                "Niri config validation failed; local.kdl left unchanged.",
                            );
                            status_done.set_text(err_msg);
                            coord_done.toast(&match loc {
                                UiLocale::ZhCn => err_msg.to_string(),
                                UiLocale::EnUs => format!("{err_msg} ({err})"),
                            });
                            rows_done();
                        }
                    }
                },
            );
        });
    }

    {
        let rf = Rc::clone(&refresh_keybinds_fn);
        kb_search.connect_search_changed(move |_| rf());
    }

    // Hook for `Ctrl+K` JumpAction::InspectKeybind
    {
        let search_hook_entry = kb_search;
        let sel_ref = Rc::clone(&selected_cat);
        let all_btns = Rc::clone(&cat_buttons_state);
        let coord_c = coord.clone();
        *coord.inspect_keybind_hook.borrow_mut() = Some(Box::new(move |chord: &str| {
            *sel_ref.borrow_mut() = None;
            for (opt_k, b) in all_btns.borrow().iter() {
                set_pill_active(b, opt_k.is_none());
            }
            search_hook_entry.set_text(chord);
            coord_c.scroll_and_flash_card("keybinds-table");
        }));
    }

    page.append(&kb_card);
    scroller
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notification_regex_validation_rejects_malformed_patterns() {
        assert!(validate_notification_regex("").is_ok());
        assert!(validate_notification_regex("^Steam$").is_ok());
        assert!(validate_notification_regex("(foo|bar).*baz").is_ok());
        assert!(validate_notification_regex("[unclosed").is_err());
        assert!(validate_notification_regex("(unclosed").is_err());
        assert!(validate_notification_regex("(foo|bar)+").is_ok());
    }

    #[test]
    fn notification_rule_matching_and_keybind_category_localization_work() {
        let dir = std::env::temp_dir().join(format!(
            "selandia-notif-domain-test-{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let rules_path = dir.join("rules.json");
        let _ = std::fs::remove_file(&rules_path);
        assert!(
            selandia_sys::NotificationRuleEngine::load(None, Some(&rules_path))
                .rules()
                .is_empty()
        );

        let rule = selandia_sys::NotificationRule {
            id: "steam-silent".into(),
            name: "steam-silent".into(),
            enabled: true,
            app_name_regex: Some("^Steam$".into()),
            summary_regex: Some("Friend.*online".into()),
            body_regex: None,
            category_regex: None,
            desktop_entry_regex: None,
            urgency_regex: None,
            action: selandia_sys::NotificationRuleAction::MuteToDrawer,
        };
        let engine = selandia_sys::NotificationRuleEngine::new(vec![rule]);
        engine
            .save(None, Some(&rules_path))
            .expect("save rule json");
        let reloaded = selandia_sys::NotificationRuleEngine::load(None, Some(&rules_path));
        assert_eq!(reloaded.rules().len(), 1);
        let hit = reloaded.evaluate(&selandia_sys::NotificationEvalInput {
            app_name: "Steam",
            summary: "Friend Nyx is now online",
            body: "",
            category: "",
            desktop_entry: "",
            urgency: 1,
        });
        assert!(!hit.show_popup && hit.archive_to_drawer);
        assert_eq!(hit.matched_rule_id.as_deref(), Some("steam-silent"));

        let miss = reloaded.evaluate(&selandia_sys::NotificationEvalInput {
            app_name: "Firefox",
            summary: "Friend Nyx is now online",
            body: "",
            category: "",
            desktop_entry: "",
            urgency: 1,
        });
        assert!(miss.show_popup && miss.archive_to_drawer && miss.matched_rule_id.is_none());

        assert!(!localize_keybind_category("Windows", UiLocale::ZhCn).is_empty());
        assert!(!localize_keybind_category("Windows", UiLocale::EnUs).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn custom_keybind_ui_copy_passes_strict_single_language_audit() {
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let d_loc = match loc {
                UiLocale::ZhCn => DesignLocale::ZhCn,
                UiLocale::EnUs => DesignLocale::EnUs,
            };
            for s in [
                tr(loc, "管理自定义快捷键", "Manage Custom Keybinds"),
                tr(loc, "按键组合（如：Mod+Shift+T）", "Chord (e.g. Mod+Shift+T)"),
                tr(loc, "启动命令（如：alacritty）", "Command (e.g. alacritty)"),
                tr(loc, "快捷键说明（可选）", "Title (optional)"),
                tr(loc, "锁屏可用", "Allow Locked"),
                tr(loc, "校验并保存", "Validate & Save"),
                tr(loc, "删除", "Delete"),
                tr(
                    loc,
                    "写入 local.kdl 前将自动执行 Niri 配置语法校验，不会影响既有快捷键。",
                    "Validated against Niri config syntax before saving to local.kdl; existing shortcuts stay intact.",
                ),
                tr(
                    loc,
                    "当前尚未保存自定义快捷键，可在上方输入组合键与命令后点击校验并保存。",
                    "No custom keybinds saved yet. Enter a chord and command above, then click Validate & Save.",
                ),
                tr(
                    loc,
                    "按键组合格式无效，请使用如 Mod+Shift+T 的按键组合且勿包含空格或引号。",
                    "Invalid key chord; use '+'-separated key tokens (e.g. Mod+Shift+T) without spaces or quotes.",
                ),
                tr(
                    loc,
                    "启动命令不能为空，且引号须成对闭合。",
                    "Command cannot be empty and any quotes must be properly closed.",
                ),
                tr(
                    loc,
                    "自定义快捷键已通过 Niri 配置校验并保存至 local.kdl。",
                    "Custom keybind validated and saved to local.kdl.",
                ),
                tr(
                    loc,
                    "Niri 配置校验失败，已拦截写入并保留原有 local.kdl。",
                    "Niri config validation failed; local.kdl left unchanged.",
                ),
            ] {
                assert_eq!(
                    validate_single_language_copy(d_loc, s),
                    Ok(()),
                    "copy violation for {loc:?}: {s:?}"
                );
            }
        }
    }
}
