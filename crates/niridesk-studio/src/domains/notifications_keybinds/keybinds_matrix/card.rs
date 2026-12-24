//! Card `"keybinds-table"` assembly for Domain 9 Sub-Tab 2 (`"keybinds"`).
//!
//! - **What this file owns**: Constructing the custom-keybind editor form, conflict hint banner,
//!   search/category/scroll containers, wiring `custom_rows` and `matrix_render`, async initial
//!   load, validated save handler, `connect_destroy` slot cleanup, and `coord.inspect_keybind_hook`.
//! - **Explicitly does NOT touch**: Core `conf/binds/*.kdl` files, notification rules, or window
//!   rules.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    CustomKeybindEntry, NiriAction, NiriKeybind, load_custom_keybinds, parse_niri_keybinds,
    save_custom_keybinds_validated, split_command_args, validate_custom_keybind_chord,
};

use super::custom_rows::{CustomRowsCtx, RebuildCustomRowsFn, build_rebuild_custom_rows_fn};
use super::helpers::{
    format_chord_conflict_hint, format_hero_shortcuts_badge, format_keybinds_badge,
    upsert_custom_keybind_normalized,
};
use super::matrix_render::{
    CatButtonsState, MatrixRenderCtx, RefreshKeybindsSlot, build_rebuild_cat_pills_fn,
    build_refresh_keybinds_fn,
};
use crate::domains::notifications_keybinds::set_flow_children_unfocusable;
use crate::domains::{
    DomainCoordinator, build_section_card, make_pill_button, set_pill_active, set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

/// Build Card `"keybinds-table"` for Sub-Tab 2 (`"keybinds"`).
pub(in crate::domains::notifications_keybinds) fn build_keybinds_matrix_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    hero_badge: &gtk4::Label,
    loc: UiLocale,
) -> gtk4::Box {
    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");
    let (kb_card, kb_hdr, kb_body) = build_section_card(
        tr(loc, "全局快捷键可视化速查矩阵", "Visual Global Keybind Matrix"),
        Some(tr(
            loc,
            "实时解析 config.kdl 及所有模块化绑定文件，支持按按键组合、动作说明与分类即时检索。",
            "Live-parsed from config.kdl and modular keybind files; filter instantaneously by chord, action, or category.",
        )),
    );
    kb_card.set_vexpand(true);
    kb_body.set_vexpand(true);

    let init_badge_txt = format_keybinds_badge(initial.keybinds.len(), initial.keybinds.len(), loc);
    let kb_count_badge = gtk4::Label::new(Some(&init_badge_txt));
    kb_count_badge.add_css_class("nd-badge");
    kb_count_badge.add_css_class("nd-tabular");
    kb_hdr.append(&kb_count_badge);

    // Custom Keybind Manager (`conf/custom-binds.kdl`) — loaded asynchronously off the GTK main thread.
    let niri_root_cfg = runtime.niri_root_config.clone();
    let niri_dir = niri_root_cfg
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    let custom_binds_state: Rc<RefCell<Vec<CustomKeybindEntry>>> = Rc::new(RefCell::new(Vec::new()));
    let custom_loading = Rc::new(Cell::new(true));
    let custom_save_busy = Rc::new(Cell::new(false));
    let show_all_keybinds = Rc::new(Cell::new(false));

    let custom_expander = gtk4::Expander::builder()
        .label(tr(loc, "管理自定义快捷键", "Manage Custom Keybinds"))
        .expanded(false)
        .hexpand(true)
        .build();
    custom_expander.add_css_class("nd-disclosure");
    set_pointer(&custom_expander);

    let custom_panel = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    custom_panel.add_css_class("nd-inset");

    // Responsive 2-row form prevents clipping at `tightening_threshold(880)` in `en_US`.
    let custom_entries_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .homogeneous(false)
        .min_children_per_line(1)
        .max_children_per_line(3)
        .column_spacing(8)
        .row_spacing(6)
        .hexpand(true)
        .build();

    let custom_chord_entry = gtk4::Entry::builder()
        .placeholder_text(tr(
            loc,
            "按键组合（如：Mod+Shift+T）",
            "Chord (e.g. Mod+Shift+T)",
        ))
        .width_chars(18)
        .hexpand(true)
        .build();
    custom_chord_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "自定义按键组合",
        "Custom key chord",
    ))]);

    let custom_cmd_entry = gtk4::Entry::builder()
        .placeholder_text(tr(
            loc,
            "启动命令（如：Alacritty）",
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

    let custom_actions_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .homogeneous(false)
        .min_children_per_line(1)
        .max_children_per_line(2)
        .column_spacing(12)
        .row_spacing(6)
        .hexpand(true)
        .build();

    let custom_lock_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let custom_lock_lbl = gtk4::Label::new(Some(tr(loc, "锁屏可用", "Allow Locked")));
    custom_lock_lbl.add_css_class("nd-caption");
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
    // Keep save disabled until async initial load finishes (and permanently in read-only mode).
    btn_save_custom.set_sensitive(false);
    if runtime.read_only_mode {
        custom_chord_entry.set_sensitive(false);
        custom_cmd_entry.set_sensitive(false);
        custom_title_entry.set_sensitive(false);
        custom_lock_switch.set_sensitive(false);
        custom_chord_entry.set_tooltip_text(Some(ro_tip));
        custom_cmd_entry.set_tooltip_text(Some(ro_tip));
        custom_title_entry.set_tooltip_text(Some(ro_tip));
        custom_lock_switch.set_tooltip_text(Some(ro_tip));
        btn_save_custom.set_tooltip_text(Some(ro_tip));
    }

    custom_entries_flow.insert(&custom_chord_entry, -1);
    custom_entries_flow.insert(&custom_cmd_entry, -1);
    custom_entries_flow.insert(&custom_title_entry, -1);
    set_flow_children_unfocusable(&custom_entries_flow);

    custom_actions_flow.insert(&custom_lock_box, -1);
    custom_actions_flow.insert(&btn_save_custom, -1);
    set_flow_children_unfocusable(&custom_actions_flow);

    custom_panel.append(&custom_entries_flow);
    custom_panel.append(&custom_actions_flow);

    let conflict_hint_lbl = gtk4::Label::new(None);
    conflict_hint_lbl.add_css_class("nd-badge");
    conflict_hint_lbl.set_halign(gtk4::Align::Start);
    conflict_hint_lbl.set_wrap(true);
    conflict_hint_lbl.set_visible(false);
    custom_panel.append(&conflict_hint_lbl);

    let default_custom_hint = tr(
        loc,
        "写入 custom-binds.kdl 前将自动执行 Niri 配置语法校验，不会影响既有内置快捷键。",
        "Validated against Niri config syntax before saving to custom-binds.kdl; built-in shortcuts stay intact.",
    );
    let custom_status_lbl = gtk4::Label::new(Some(default_custom_hint));
    custom_status_lbl.add_css_class("nd-caption");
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

    let selected_cat: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let cat_buttons_state: CatButtonsState = Rc::new(RefCell::new(Vec::new()));

    let kb_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(440)
        .hexpand(true)
        .vexpand(true)
        .build();
    let kb_rows_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    kb_rows_box.set_hexpand(true);
    kb_scroll.set_child(Some(&kb_rows_box));
    kb_body.append(&kb_scroll);

    let all_binds_state: Rc<RefCell<Vec<NiriKeybind>>> =
        Rc::new(RefCell::new(initial.keybinds.clone()));

    let update_conflict_hint_fn: Rc<dyn Fn()> = {
        let ce_h = custom_chord_entry.clone();
        let all_h = Rc::clone(&all_binds_state);
        let custom_h = Rc::clone(&custom_binds_state);
        let hint_lbl = conflict_hint_lbl;

        Rc::new(move || {
            let binds = all_h.borrow();
            let customs = custom_h.borrow();
            match format_chord_conflict_hint(&binds, &customs, &ce_h.text(), loc) {
                Some((msg, is_builtin_conflict)) => {
                    hint_lbl.remove_css_class("nd-badge-warn");
                    hint_lbl.remove_css_class("nd-badge-accent");
                    hint_lbl.add_css_class(if is_builtin_conflict {
                        "nd-badge-warn"
                    } else {
                        "nd-badge-accent"
                    });
                    hint_lbl.set_text(&msg);
                    hint_lbl.set_visible(true);
                }
                None => {
                    hint_lbl.set_visible(false);
                }
            }
        })
    };
    {
        let u_fn = Rc::clone(&update_conflict_hint_fn);
        custom_chord_entry.connect_changed(move |_| u_fn());
    }

    let refresh_keybinds_slot: RefreshKeybindsSlot = Rc::new(RefCell::new(None));
    let refresh_keybinds_weak = Rc::downgrade(&refresh_keybinds_slot);
    let refresh_keybinds_fn = build_refresh_keybinds_fn(MatrixRenderCtx {
        all_binds_state: Rc::clone(&all_binds_state),
        kb_search: kb_search.clone(),
        selected_cat: Rc::clone(&selected_cat),
        show_all_keybinds,
        kb_rows_box,
        kb_count_badge,
        refresh_keybinds_weak,
        loc,
    });
    *refresh_keybinds_slot.borrow_mut() = Some(Rc::clone(&refresh_keybinds_fn));

    let rebuild_cat_pills_fn = build_rebuild_cat_pills_fn(
        Rc::clone(&all_binds_state),
        cat_pills_flow,
        Rc::clone(&selected_cat),
        Rc::clone(&cat_buttons_state),
        Rc::clone(&refresh_keybinds_fn),
        loc,
    );

    rebuild_cat_pills_fn();
    refresh_keybinds_fn();

    let custom_rows_slot: Rc<RefCell<Option<RebuildCustomRowsFn>>> = Rc::new(RefCell::new(None));
    let custom_rows_slot_weak = Rc::downgrade(&custom_rows_slot);

    let rebuild_custom_rows_fn = build_rebuild_custom_rows_fn(CustomRowsCtx {
        custom_list_box,
        custom_binds_state: Rc::clone(&custom_binds_state),
        custom_loading: Rc::clone(&custom_loading),
        runtime: runtime.clone(),
        coord: coord.clone(),
        custom_status_lbl: custom_status_lbl.clone(),
        custom_save_busy: Rc::clone(&custom_save_busy),
        btn_save_custom: btn_save_custom.clone(),
        all_binds_state: Rc::clone(&all_binds_state),
        hero_badge: hero_badge.clone(),
        rebuild_cat_pills_fn: Rc::clone(&rebuild_cat_pills_fn),
        refresh_keybinds_fn: Rc::clone(&refresh_keybinds_fn),
        update_conflict_hint_fn: Rc::clone(&update_conflict_hint_fn),
        custom_rows_slot_weak: custom_rows_slot_weak.clone(),
        niri_dir: niri_dir.clone(),
        niri_root_cfg: niri_root_cfg.clone(),
        loc,
        ro_tip,
    });
    *custom_rows_slot.borrow_mut() = Some(Rc::clone(&rebuild_custom_rows_fn));
    {
        let custom_slot_destroy = Rc::clone(&custom_rows_slot);
        let refresh_slot_destroy = Rc::clone(&refresh_keybinds_slot);
        kb_card.connect_destroy(move |_| {
            *custom_slot_destroy.borrow_mut() = None;
            *refresh_slot_destroy.borrow_mut() = None;
        });
    }
    rebuild_custom_rows_fn();

    // Load custom keybinds asynchronously off the GTK main thread.
    {
        let dir_init = niri_dir.clone();
        let custom_init = Rc::clone(&custom_binds_state);
        let loading_init = Rc::clone(&custom_loading);
        let busy_init = Rc::clone(&custom_save_busy);
        let save_init = btn_save_custom.downgrade();
        let slot_init = custom_rows_slot_weak.clone();
        let conflict_init = Rc::clone(&update_conflict_hint_fn);
        let ro_init = runtime.read_only_mode;
        coord.spawn_scoped(
            runtime,
            async move {
                tokio::task::spawn_blocking(move || load_custom_keybinds(&dir_init))
                    .await
                    .unwrap_or_default()
            },
            move |loaded| {
                loading_init.set(false);
                *custom_init.borrow_mut() = loaded;
                if let Some(sb) = save_init.upgrade() {
                    sb.set_sensitive(!ro_init && !busy_init.get());
                }
                if let Some(slot) = slot_init.upgrade()
                    && let Some(ref cb) = *slot.borrow()
                {
                    cb();
                }
                conflict_init();
            },
        );
    }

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
        let loading_ref = Rc::clone(&custom_loading);
        let busy_ref = Rc::clone(&custom_save_busy);
        let ce = custom_chord_entry;
        let cmde = custom_cmd_entry;
        let te = custom_title_entry;
        let lsw = custom_lock_switch;
        let status_s = custom_status_lbl;
        let btn_s = btn_save_custom;
        let all_binds_s = Rc::clone(&all_binds_state);
        let hero_s = hero_badge.downgrade();
        let pills_s = Rc::clone(&rebuild_cat_pills_fn);
        let refresh_s = Rc::clone(&refresh_keybinds_fn);
        let conflict_s = Rc::clone(&update_conflict_hint_fn);
        let rows_s = custom_rows_slot_weak;
        let dir_s = niri_dir;
        let root_s = niri_root_cfg;

        btn_s.clone().connect_clicked(move |_| {
            if rt_save.read_only_mode || loading_ref.get() || busy_ref.get() {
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
            upsert_custom_keybind_normalized(&mut next_entries, new_entry);

            busy_ref.set(true);
            btn_s.set_sensitive(false);
            if let Some(slot) = rows_s.upgrade()
                && let Some(ref cb) = *slot.borrow()
            {
                cb();
            }
            status_s.remove_css_class("error");
            status_s.set_text(tr(
                loc,
                "正在执行 Niri 配置语法校验并写入 custom-binds.kdl…",
                "Validating Niri configuration and writing custom-binds.kdl…",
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
            let hero_done = hero_s.clone();
            let pills_done = Rc::clone(&pills_s);
            let refresh_done = Rc::clone(&refresh_s);
            let conflict_done = Rc::clone(&conflict_s);
            let rows_done = rows_s.clone();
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
                    let parse_res = tokio::task::spawn_blocking(move || {
                        parse_niri_keybinds(&root_bg).map_err(|e| e.to_string())
                    })
                    .await
                    .map_err(|e| format!("keybind parse task panicked: {e}"))
                    .and_then(|r| r);
                    let (reloaded_opt, parse_err) = match parse_res {
                        Ok(list) => (Some(list), None),
                        Err(err) => (None, Some(err)),
                    };
                    let reload_err = if let Some(client) = niri_client {
                        client
                            .action(NiriAction::LoadConfigFile { path: None })
                            .await
                            .err()
                            .map(|e| e.to_string())
                    } else {
                        None
                    };
                    Ok::<
                        (
                            Vec<CustomKeybindEntry>,
                            Option<Vec<NiriKeybind>>,
                            Option<String>,
                            Option<String>,
                        ),
                        String,
                    >((next_bg, reloaded_opt, parse_err, reload_err))
                },
                move |res| {
                    busy_done.set(false);
                    btn_done.set_sensitive(!rt_done.read_only_mode);
                    match res {
                        Ok((saved_entries, reloaded_opt, parse_err, reload_err)) => {
                            *custom_done.borrow_mut() = saved_entries;
                            if let Some(reloaded) = reloaded_opt {
                                let total = reloaded.len();
                                *all_binds_done.borrow_mut() = reloaded;
                                if let Some(hb) = hero_done.upgrade() {
                                    hb.set_text(&format_hero_shortcuts_badge(total, loc));
                                }
                            }
                            ce_done.set_text("");
                            cmde_done.set_text("");
                            te_done.set_text("");
                            lsw_done.set_active(false);
                            let mut warns = Vec::new();
                            if let Some(e) = parse_err {
                                warns.push(format!("parse: {e}"));
                            }
                            if let Some(e) = reload_err {
                                warns.push(format!("reload: {e}"));
                            }
                            if warns.is_empty() {
                                status_done.remove_css_class("error");
                                let msg = tr(
                                    loc,
                                    "自定义快捷键已通过 Niri 配置校验并保存至 custom-binds.kdl。",
                                    "Custom keybind validated and saved to custom-binds.kdl.",
                                );
                                status_done.set_text(msg);
                                coord_done.toast(msg);
                            } else {
                                status_done.add_css_class("error");
                                let base = tr(
                                    loc,
                                    "已保存 custom-binds.kdl，但重载或解析出现异常",
                                    "Saved custom-binds.kdl, but reload or re-parse failed",
                                );
                                let msg = format!("{base} ({})", warns.join("; "));
                                status_done.set_text(&msg);
                                coord_done.toast(&msg);
                            }
                            if let Some(slot) = rows_done.upgrade()
                                && let Some(ref cb) = *slot.borrow()
                            {
                                cb();
                            }
                            pills_done();
                            refresh_done();
                            conflict_done();
                        }
                        Err(err) => {
                            status_done.add_css_class("error");
                            let base = tr(
                                loc,
                                "Niri 配置校验失败，已拦截写入并保留原有 custom-binds.kdl。",
                                "Niri config validation failed; custom-binds.kdl left unchanged.",
                            );
                            let msg = format!("{base} ({err})");
                            status_done.set_text(&msg);
                            coord_done.toast(&msg);
                            if let Some(slot) = rows_done.upgrade()
                                && let Some(ref cb) = *slot.borrow()
                            {
                                cb();
                            }
                        }
                    }
                },
            );
        });
    }

    {
        let rf = refresh_keybinds_fn;
        kb_search.connect_search_changed(move |_| rf());
    }

    // Hook for `Ctrl+K` JumpAction::InspectKeybind
    {
        let search_hook_entry = kb_search;
        let sel_ref = selected_cat;
        let all_btns = cat_buttons_state;
        let coord_c = coord.clone();
        *coord.inspect_keybind_hook.borrow_mut() = Some(Box::new(move |chord: &str| {
            *sel_ref.borrow_mut() = None;
            for (opt_k, b) in all_btns.borrow().iter() {
                set_pill_active(b, opt_k.is_none());
            }
            search_hook_entry.set_text(chord);
            coord_c.navigate_to(
                niridesk_ipc::StudioTab::NotificationsKeybinds,
                "keybinds-table",
            );
        }));
    }

    kb_card
}
