//! Domain 9: Notifications & Keybinds (`通知与快捷键` / `Notifications & Keybinds`):
//! - Per-App Notification Regex & Urgency Rules CRUD (`NotificationRuleEngine` + `StateStore`)
//! - Quick Do-Not-Disturb & Clear History IPC controls
//! - Searchable `137+` Visual `<kbd>` Global Keybind Matrix with category filter pills

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use gtk4::prelude::*;
use selandia_design::{
    UiLocale as DesignLocale, contains_cjk, tr, validate_single_language_copy,
};
use selandia_ipc::{DaemonRequest, UiLocale};
use selandia_sys::{
    NiriKeybind, NotificationRule, NotificationRuleAction, NotificationRuleEngine, StateStore,
    default_state_db_path, search_keybinds,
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

fn persist_notification_rules(runtime: &StudioRuntime, rules: &[NotificationRule]) {
    if runtime.read_only_mode {
        return;
    }
    let snapshot = rules.to_vec();
    runtime.tokio_rt.spawn(async move {
        let mut store = StateStore::open_wal(default_state_db_path()).ok();
        let json_path = NotificationRuleEngine::default_json_path();
        let engine = NotificationRuleEngine::new(snapshot);
        if let Err(err) = engine.save(store.as_mut(), Some(&json_path)) {
            tracing::warn!(?err, "failed saving notification rules");
        }
    });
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

    let btn_dnd = make_pill_button(tr(loc, "切换勿扰模式", "Toggle Do Not Disturb"), false);
    {
        let rt = runtime.clone();
        btn_dnd.connect_clicked(move |_| {
            rt.send_daemon_ipc(DaemonRequest::DoNotDisturbToggle);
        });
    }
    let btn_clear = make_pill_button(tr(loc, "清空通知历史", "Clear Notifications"), false);
    {
        let rt = runtime.clone();
        btn_clear.connect_clicked(move |_| {
            rt.send_daemon_ipc(DaemonRequest::NotificationsClear);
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
    let app_entry = gtk4::Entry::builder()
        .placeholder_text(tr(loc, "应用匹配正则（如：Steam）", "App regex (e.g. Steam)"))
        .hexpand(true)
        .build();
    let summary_entry = gtk4::Entry::builder()
        .placeholder_text(tr(loc, "标题匹配正则（可选）", "Summary regex (optional)"))
        .hexpand(true)
        .build();

    let action_list = gtk4::StringList::new(&action_choices(loc));
    let action_dd = gtk4::DropDown::new(Some(action_list), gtk4::Expression::NONE);
    action_dd.set_selected(0);
    set_pointer(&action_dd);

    let btn_add_rule = make_pill_button(tr(loc, "添加规则", "Add Rule"), true);

    form_row.append(&name_entry);
    form_row.append(&app_entry);
    form_row.append(&summary_entry);
    form_row.append(&action_dd);
    form_row.append(&btn_add_rule);
    rules_body.append(&form_row);

    let rules_status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "规则按顺序自上而下匹配，首条命中的启用规则立即生效。",
        "Rules evaluate top-to-bottom; the first matching enabled rule takes effect.",
    )));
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

            for (idx, rule) in snapshot.iter().enumerate() {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                row.add_css_class("nyx-stream-row");
                row.set_hexpand(true);

                let sw = gtk4::Switch::new();
                sw.set_active(rule.enabled);
                sw.set_valign(gtk4::Align::Center);
                set_pointer(&sw);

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

                let del_btn = gtk4::Button::with_label(tr(loc, "删除", "Delete"));
                del_btn.add_css_class("nyx-pill-btn");
                del_btn.add_css_class("nyx-action-danger");
                del_btn.set_valign(gtk4::Align::Center);
                set_pointer(&del_btn);

                let rule_id_toggle = rule.id.clone();
                let st_toggle = Rc::clone(&state_ref);
                let rt_toggle = rt_base.clone();
                sw.connect_state_set(move |_, enabled| {
                    {
                        let mut list = st_toggle.borrow_mut();
                        if let Some(target) = list.iter_mut().find(|r| r.id == rule_id_toggle) {
                            target.enabled = enabled;
                        }
                    }
                    let current = st_toggle.borrow();
                    persist_notification_rules(&rt_toggle, &current);
                    glib::Propagation::Proceed
                });

                let rule_id_del = rule.id.clone();
                let st_del = Rc::clone(&state_ref);
                let rt_del = rt_base.clone();
                let slot_del = Rc::clone(&slot_ref);
                del_btn.connect_clicked(move |_| {
                    {
                        let mut list = st_del.borrow_mut();
                        list.retain(|r| r.id != rule_id_del);
                    }
                    {
                        let current = st_del.borrow();
                        persist_notification_rules(&rt_del, &current);
                    }
                    if let Some(ref cb) = *slot_del.borrow() {
                        cb();
                    }
                });

                row.append(&sw);
                row.append(&text_col);
                row.append(&act_badge);
                row.append(&del_btn);
                list_container.append(&row);
            }
        })
    };
    *rebuild_slot.borrow_mut() = Some(Rc::clone(&rebuild_rules_fn));
    rebuild_rules_fn();

    {
        let st_add = Rc::clone(&rules_state);
        let rt_add = runtime.clone();
        let rebuild_c = Rc::clone(&rebuild_rules_fn);
        let ne = name_entry;
        let ae = app_entry;
        let se = summary_entry;
        let dd = action_dd;
        let status_c = rules_status_lbl;

        btn_add_rule.connect_clicked(move |_| {
            let app_pat = ae.text().trim().to_string();
            let sum_pat = se.text().trim().to_string();
            if app_pat.is_empty() && sum_pat.is_empty() {
                status_c.set_text(tr(
                    loc,
                    "请至少填写应用匹配正则或标题匹配正则中的一项。",
                    "Please enter at least an application regex or summary regex.",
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
                persist_notification_rules(&rt_add, &list);
            }
            ne.set_text("");
            ae.set_text("");
            se.set_text("");
            status_c.set_text(tr(
                loc,
                "已保存新通知过滤规则并写入本地数据库。",
                "Saved notification rule to persistent store.",
            ));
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

    let kb_search = gtk4::SearchEntry::builder()
        .placeholder_text(tr(
            loc,
            "搜索快捷键或功能（如：Mod+Space、截图、工作区、Alacritty）",
            "Search key chord or action (e.g. Mod+Space, screenshot, workspace, Alacritty)",
        ))
        .hexpand(true)
        .build();
    kb_body.append(&kb_search);

    // Build deduplicated localized category filter pills
    let cat_pills_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .max_children_per_line(8)
        .column_spacing(6)
        .row_spacing(6)
        .build();

    let mut cat_labels: Vec<String> = Vec::new();
    for kb in &initial.keybinds {
        let lbl = localize_keybind_category(&kb.category, loc);
        if !cat_labels.contains(&lbl) {
            cat_labels.push(lbl);
        }
    }

    let selected_cat: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let mut cat_buttons: Vec<(Option<String>, gtk4::Button)> = Vec::new();

    let all_cat_btn = make_pill_button(tr(loc, "全部分类", "All Categories"), true);
    cat_pills_flow.insert(&all_cat_btn, -1);
    cat_buttons.push((None, all_cat_btn));

    for cat_lbl in &cat_labels {
        let b = make_pill_button(cat_lbl, false);
        cat_pills_flow.insert(&b, -1);
        cat_buttons.push((Some(cat_lbl.clone()), b));
    }
    kb_body.append(&cat_pills_flow);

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

    let all_binds_rc: Rc<Vec<NiriKeybind>> = Rc::new(initial.keybinds.clone());

    let refresh_keybinds_fn: Rc<dyn Fn()> = {
        let binds_ref = Rc::clone(&all_binds_rc);
        let search_w = kb_search.clone();
        let cat_ref = Rc::clone(&selected_cat);
        let rows_container = kb_rows_box;
        let count_lbl = kb_count_badge;
        let hero_lbl = hero_badge;

        Rc::new(move || {
            clear_box_children(&rows_container);
            let q = search_w.text();
            let q_trim = q.trim();
            let active_cat = cat_ref.borrow().clone();

            // Match against both raw NiriKeybind fields and localized title/category
            let q_lower = q_trim.to_lowercase();
            let base_hits: Vec<&NiriKeybind> = if q_trim.is_empty() {
                binds_ref.iter().collect()
            } else {
                let raw_matched = search_keybinds(&binds_ref, q_trim);
                binds_ref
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
                format!("{} / {} 项快捷键", filtered.len(), binds_ref.len())
            } else {
                format!("{} / {} Shortcuts", filtered.len(), binds_ref.len())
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

    refresh_keybinds_fn();

    {
        let rf = Rc::clone(&refresh_keybinds_fn);
        kb_search.connect_search_changed(move |_| rf());
    }

    let cat_buttons_rc = Rc::new(cat_buttons);
    for (cat_opt, btn) in cat_buttons_rc.iter() {
        let chosen = cat_opt.clone();
        let sel_ref = Rc::clone(&selected_cat);
        let all_btns = Rc::clone(&cat_buttons_rc);
        let rf = Rc::clone(&refresh_keybinds_fn);
        btn.connect_clicked(move |_| {
            *sel_ref.borrow_mut() = chosen.clone();
            for (opt_k, b) in all_btns.iter() {
                set_pill_active(b, *opt_k == chosen);
            }
            rf();
        });
    }

    // Hook for `Ctrl+K` JumpAction::InspectKeybind
    {
        let search_hook_entry = kb_search;
        let sel_ref = Rc::clone(&selected_cat);
        let all_btns = Rc::clone(&cat_buttons_rc);
        let coord_c = coord.clone();
        *coord.inspect_keybind_hook.borrow_mut() = Some(Box::new(move |chord: &str| {
            *sel_ref.borrow_mut() = None;
            for (opt_k, b) in all_btns.iter() {
                set_pill_active(b, opt_k.is_none());
            }
            search_hook_entry.set_text(chord);
            coord_c.scroll_and_flash_card("keybinds-table");
        }));
    }

    page.append(&kb_card);
    scroller
}
