//! Domain 9 Sub-Tab 2 (`"keybinds"`) — Custom Keybinds Manager with Live Built-In Conflict
//! Hint & Searchable `<kbd>` Global Shortcut Matrix (`"keybinds-table"`).
//!
//! - **What this file owns**:
//!   1. Isolated custom Niri keybinds CRUD (`load_custom_keybinds`, `save_custom_keybinds_validated`)
//!      targeting `niri/conf/custom-binds.kdl` (with legacy `conf/local.kdl` migration).
//!   2. Live chord normalization and conflict hint checking typed key chords against built-in
//!      Niri shortcuts parsed from `conf/binds/*.kdl` (`normalize_chord_key`,
//!      `find_conflicting_builtin_keybind`).
//!   3. Searchable visual `<kbd>` matrix across all live-parsed `NiriKeybind` entries with
//!      category filter pills and `coord.inspect_keybind_hook` support for `Ctrl+K`.
//! - **Explicitly does NOT touch**: Core `conf/binds/*.kdl` files, notification rules, or window
//!   rules (`notif_rules.rs`, `window_rules_ui.rs`).
//! - **Fault-isolation & safety boundaries**: Custom keybind writes stage and validate the entire
//!   `config.kdl` tree via `niri validate -c` before atomic commit; user-entered chords/commands
//!   carry `.nd-user-content` so strict single-language audits never reject real CLI commands.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    CustomKeybindEntry, NiriAction, NiriKeybind, load_custom_keybinds, parse_niri_keybinds,
    save_custom_keybinds_validated, search_keybinds, split_command_args,
    validate_custom_keybind_chord,
};

use super::set_flow_children_unfocusable;
use crate::domains::{
    DomainCoordinator, build_list, build_section_card, clear_box_children, configure_ellipsize,
    confirm_destructive, make_pill_button, set_pill_active, set_pointer,
};
use crate::i18n_helpers::{
    localize_keybind_category, localize_keybind_title, localize_keychord_badge,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

const INITIAL_KEYBIND_CAP: usize = 240;

/// Normalize a keybind chord (`Shift+Mod+T` == `mod+shift+t`) for live conflict detection,
/// deduplicated upsert, and deletion regardless of modifier order or case.
pub(super) fn normalize_chord_key(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let parts: Vec<String> = trimmed
        .split('+')
        .map(|p| p.trim().to_ascii_lowercase())
        .filter(|p| !p.is_empty())
        .collect();
    if parts.is_empty() {
        return String::new();
    }
    if parts.len() == 1 {
        return parts[0].clone();
    }
    let mut mods = parts[..parts.len() - 1].to_vec();
    mods.sort_unstable();
    let key = &parts[parts.len() - 1];
    format!("{}+{key}", mods.join("+"))
}

/// Find a built-in Niri keybind (not originating from `custom-binds.kdl`) whose normalized chord
/// conflicts with `typed_chord`.
pub(super) fn find_conflicting_builtin_keybind<'a>(
    all_binds: &'a [NiriKeybind],
    typed_chord: &str,
) -> Option<&'a NiriKeybind> {
    let norm = normalize_chord_key(typed_chord);
    if norm.is_empty() {
        return None;
    }
    all_binds.iter().find(|kb| {
        let is_custom_file = kb
            .source_file
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|name| name == "custom-binds.kdl");
        !is_custom_file && normalize_chord_key(&kb.chord) == norm
    })
}

fn format_chord_conflict_hint(
    all_binds: &[NiriKeybind],
    custom_entries: &[CustomKeybindEntry],
    typed_chord: &str,
    loc: UiLocale,
) -> Option<(String, bool)> {
    let clean = typed_chord.trim();
    if clean.is_empty() || validate_custom_keybind_chord(clean).is_err() {
        return None;
    }
    if let Some(conflict) = find_conflicting_builtin_keybind(all_binds, clean) {
        let chord_disp = localize_keychord_badge(&conflict.chord, loc);
        let action_disp = localize_keybind_title(conflict, loc);
        let msg = match loc {
            UiLocale::ZhCn => format!(
                "按键冲突提示：{chord_disp} 已被内置快捷键占用（{action_disp}），保存将覆盖默认动作。"
            ),
            UiLocale::EnUs => format!(
                "Chord conflict: {chord_disp} is already bound to built-in shortcut ({action_disp}); saving overrides it."
            ),
        };
        return Some((msg, true));
    }
    let norm = normalize_chord_key(clean);
    if custom_entries
        .iter()
        .any(|e| normalize_chord_key(&e.chord) == norm)
    {
        let msg = tr(
            loc,
            "提示：该按键组合已存在自定义绑定，保存将更新其执行命令。",
            "Note: this chord already exists in custom keybinds; saving will update it.",
        )
        .to_string();
        return Some((msg, false));
    }
    None
}

/// Upsert a custom keybind matched by normalized chord (`Shift+Mod+T` updates `Mod+Shift+T`).
/// Returns `true` if an existing entry was replaced, `false` if appended.
pub(super) fn upsert_custom_keybind_normalized(
    entries: &mut Vec<CustomKeybindEntry>,
    new_entry: CustomKeybindEntry,
) -> bool {
    let target = normalize_chord_key(&new_entry.chord);
    if !target.is_empty()
        && let Some(existing) = entries
            .iter_mut()
            .find(|e| normalize_chord_key(&e.chord) == target)
    {
        *existing = new_entry;
        return true;
    }
    entries.push(new_entry);
    false
}

/// Remove custom keybinds matching `chord` after normalization.
/// Returns `true` if at least one entry was removed.
pub(super) fn remove_custom_keybind_normalized(
    entries: &mut Vec<CustomKeybindEntry>,
    chord: &str,
) -> bool {
    let target = normalize_chord_key(chord);
    if target.is_empty() {
        return false;
    }
    let before = entries.len();
    entries.retain(|item| normalize_chord_key(&item.chord) != target);
    entries.len() < before
}

fn format_hero_shortcuts_badge(total: usize, loc: UiLocale) -> String {
    if loc.is_zh() {
        format!("{total} 项快捷键")
    } else {
        format!("{total} Shortcuts")
    }
}

fn format_keybinds_badge(shown: usize, total: usize, loc: UiLocale) -> String {
    if loc.is_zh() {
        format!("{shown} / {total} 项快捷键")
    } else {
        format!("{shown} / {total} Shortcuts")
    }
}

/// Build Card `"keybinds-table"` for Sub-Tab 2 (`"keybinds"`).
pub(super) fn build_keybinds_matrix_card(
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

    type CatButtonsState = Rc<RefCell<Vec<(Option<String>, gtk4::Button)>>>;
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

    type RefreshKeybindsSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
    let refresh_keybinds_slot: RefreshKeybindsSlot = Rc::new(RefCell::new(None));
    let refresh_keybinds_weak = Rc::downgrade(&refresh_keybinds_slot);
    let refresh_keybinds_fn: Rc<dyn Fn()> = {
        let binds_ref = Rc::clone(&all_binds_state);
        let search_w = kb_search.clone();
        let cat_ref = Rc::clone(&selected_cat);
        let show_all_ref = Rc::clone(&show_all_keybinds);
        let rows_weak = kb_rows_box.downgrade();
        let count_weak = kb_count_badge.downgrade();
        let self_slot_weak = refresh_keybinds_weak.clone();

        Rc::new(move || {
            let Some(rows_container) = rows_weak.upgrade() else {
                return;
            };
            clear_box_children(&rows_container);
            let binds_guard = binds_ref.borrow();
            let q = search_w.text();
            let q_trim = q.trim();
            let active_cat = cat_ref.borrow().clone();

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

            let total_filtered = filtered.len();
            let badge_str = format_keybinds_badge(total_filtered, binds_guard.len(), loc);
            if let Some(count_lbl) = count_weak.upgrade() {
                count_lbl.set_text(&badge_str);
            }

            if filtered.is_empty() {
                let empty = gtk4::Label::new(Some(tr(
                    loc,
                    "未找到匹配的快捷键组合，请尝试更换搜索词或切换分类。",
                    "No matching keyboard shortcuts found. Try another search query or category.",
                )));
                empty.add_css_class("nd-caption");
                empty.set_halign(gtk4::Align::Start);
                rows_container.append(&empty);
                return;
            }

            let show_all = show_all_ref.get();
            let visible_count = if show_all {
                total_filtered
            } else {
                total_filtered.min(INITIAL_KEYBIND_CAP)
            };

            let kb_list = build_list();
            for kb in filtered.into_iter().take(visible_count) {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                row.add_css_class("nd-row");
                row.add_css_class("compact");
                row.set_hexpand(true);

                let chord_txt = localize_keychord_badge(&kb.chord, loc);
                let kbd_lbl = gtk4::Label::new(Some(&chord_txt));
                kbd_lbl.add_css_class("nd-kbd");
                kbd_lbl.add_css_class("nd-tabular");
                kbd_lbl.set_valign(gtk4::Align::Center);

                let title_txt = localize_keybind_title(kb, loc);
                let title_lbl = gtk4::Label::new(Some(&title_txt));
                title_lbl.add_css_class("nd-row-title");
                title_lbl.set_halign(gtk4::Align::Start);
                title_lbl.set_hexpand(true);
                configure_ellipsize(&title_lbl, 46);

                row.append(&kbd_lbl);
                row.append(&title_lbl);

                if kb.allow_when_locked {
                    let lock_badge =
                        gtk4::Label::new(Some(tr(loc, "锁屏可用", "Allowed Locked")));
                    lock_badge.add_css_class("nd-badge");
                    lock_badge.add_css_class("nd-badge-ok");
                    lock_badge.set_valign(gtk4::Align::Center);
                    row.append(&lock_badge);
                }

                let cat_badge =
                    gtk4::Label::new(Some(&localize_keybind_category(&kb.category, loc)));
                cat_badge.add_css_class("nd-badge");
                cat_badge.set_valign(gtk4::Align::Center);
                row.append(&cat_badge);

                let fname = kb
                    .source_file
                    .file_name()
                    .and_then(|s| s.to_str())
                    .filter(|s| s.ends_with(".kdl"))
                    .unwrap_or("binds.kdl");
                let src_badge = gtk4::Label::new(Some(&format!("{fname} #{}", kb.line)));
                src_badge.add_css_class("nd-caption");
                src_badge.add_css_class("nd-tabular");
                src_badge.set_valign(gtk4::Align::Center);
                row.append(&src_badge);

                kb_list.append(&row);
            }
            rows_container.append(&kb_list);

            if total_filtered > visible_count {
                let foot_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                foot_row.set_hexpand(true);
                let note_txt = if loc.is_zh() {
                    format!("仅显示前 {visible_count} / {total_filtered} 项快捷键")
                } else {
                    format!("Showing first {visible_count} / {total_filtered} shortcuts")
                };
                let note_lbl = gtk4::Label::new(Some(&note_txt));
                note_lbl.add_css_class("nd-caption");
                note_lbl.set_hexpand(true);
                note_lbl.set_halign(gtk4::Align::Start);
                let btn_show_all = make_pill_button(tr(loc, "显示全部", "Show All"), false);
                let show_all_c = Rc::clone(&show_all_ref);
                let slot_c = self_slot_weak.clone();
                btn_show_all.connect_clicked(move |_| {
                    show_all_c.set(true);
                    if let Some(slot) = slot_c.upgrade()
                        && let Some(ref cb) = *slot.borrow()
                    {
                        cb();
                    }
                });
                foot_row.append(&note_lbl);
                foot_row.append(&btn_show_all);
                rows_container.append(&foot_row);
            }
        })
    };
    *refresh_keybinds_slot.borrow_mut() = Some(Rc::clone(&refresh_keybinds_fn));

    let rebuild_cat_pills_fn: Rc<dyn Fn()> = {
        let binds_ref = Rc::clone(&all_binds_state);
        let flow_w = cat_pills_flow;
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

            set_flow_children_unfocusable(&flow_w);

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
    let custom_rows_slot_weak = Rc::downgrade(&custom_rows_slot);

    let rebuild_custom_rows_fn: RebuildCustomRowsFn = {
        let list_weak = custom_list_box.downgrade();
        let custom_ref = Rc::clone(&custom_binds_state);
        let loading_ref = Rc::clone(&custom_loading);
        let rt_base = runtime.clone();
        let coord_base = coord.clone();
        let status_weak = custom_status_lbl.downgrade();
        let busy_base = Rc::clone(&custom_save_busy);
        let save_btn_weak = btn_save_custom.downgrade();
        let all_binds_base = Rc::clone(&all_binds_state);
        let hero_weak = hero_badge.downgrade();
        let pills_base = Rc::clone(&rebuild_cat_pills_fn);
        let refresh_base = Rc::clone(&refresh_keybinds_fn);
        let conflict_base = Rc::clone(&update_conflict_hint_fn);
        let slot_weak = custom_rows_slot_weak.clone();
        let niri_dir_base = niri_dir.clone();
        let niri_root_base = niri_root_cfg.clone();

        Rc::new(move || {
            let Some(list_w) = list_weak.upgrade() else {
                return;
            };
            clear_box_children(&list_w);
            if loading_ref.get() {
                let loading_lbl = gtk4::Label::new(Some(tr(
                    loc,
                    "正在读取自定义快捷键配置…",
                    "Loading custom keybinds…",
                )));
                loading_lbl.add_css_class("nd-caption");
                loading_lbl.set_halign(gtk4::Align::Start);
                list_w.append(&loading_lbl);
                return;
            }
            let snapshot = custom_ref.borrow().clone();
            if snapshot.is_empty() {
                let empty_lbl = gtk4::Label::new(Some(tr(
                    loc,
                    "当前尚未保存自定义快捷键，可在上方输入组合键与命令后点击校验并保存。",
                    "No custom keybinds saved yet. Enter a chord and command above, then click Validate & Save.",
                )));
                empty_lbl.add_css_class("nd-caption");
                empty_lbl.set_halign(gtk4::Align::Start);
                empty_lbl.set_wrap(true);
                list_w.append(&empty_lbl);
                return;
            }

            let ro = rt_base.read_only_mode;
            let is_busy = busy_base.get();
            let custom_list = build_list();
            for entry in snapshot {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                row.add_css_class("nd-row");
                row.add_css_class("compact");
                row.set_hexpand(true);

                let kbd_lbl = gtk4::Label::new(Some(&entry.chord));
                kbd_lbl.add_css_class("nd-kbd");
                kbd_lbl.add_css_class("nd-tabular");
                kbd_lbl.add_css_class("nd-user-content");
                kbd_lbl.set_valign(gtk4::Align::Center);
                row.append(&kbd_lbl);

                let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                text_col.set_hexpand(true);

                if !entry.title.trim().is_empty() {
                    let t_lbl = gtk4::Label::new(Some(entry.title.trim()));
                    t_lbl.add_css_class("nd-row-title");
                    t_lbl.add_css_class("nd-user-content");
                    t_lbl.set_halign(gtk4::Align::Start);
                    configure_ellipsize(&t_lbl, 36);
                    text_col.append(&t_lbl);
                }

                let cmd_text = entry.command.join(" ");
                let cmd_lbl = gtk4::Label::new(Some(&cmd_text));
                cmd_lbl.add_css_class("nd-caption");
                cmd_lbl.add_css_class("nd-tabular");
                cmd_lbl.add_css_class("nd-user-content");
                cmd_lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&cmd_lbl, 52);
                text_col.append(&cmd_lbl);
                row.append(&text_col);

                if entry.allow_when_locked {
                    let lock_badge =
                        gtk4::Label::new(Some(tr(loc, "锁屏可用", "Allowed Locked")));
                    lock_badge.add_css_class("nd-badge");
                    lock_badge.add_css_class("nd-badge-ok");
                    lock_badge.set_valign(gtk4::Align::Center);
                    row.append(&lock_badge);
                }

                let del_btn = gtk4::Button::with_label(tr(loc, "删除", "Delete"));
                del_btn.add_css_class("nd-action-danger");
                del_btn.set_valign(gtk4::Align::Center);
                let del_a11y = if loc.is_zh() {
                    format!("删除自定义快捷键 {}", entry.chord)
                } else {
                    format!("Delete custom keybind {}", entry.chord)
                };
                del_btn.update_property(&[gtk4::accessible::Property::Label(&del_a11y)]);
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
                let loading_del = Rc::clone(&loading_ref);
                let busy_del = Rc::clone(&busy_base);
                let save_del = save_btn_weak.clone();
                let status_del = status_weak.clone();
                let all_binds_del = Rc::clone(&all_binds_base);
                let hero_del = hero_weak.clone();
                let pills_del = Rc::clone(&pills_base);
                let refresh_del = Rc::clone(&refresh_base);
                let conflict_del = Rc::clone(&conflict_base);
                let slot_del = slot_weak.clone();
                let dir_del = niri_dir_base.clone();
                let root_del = niri_root_base.clone();

                del_btn.connect_clicked(move |btn| {
                    if rt_del.read_only_mode || loading_del.get() || busy_del.get() {
                        return;
                    }
                    let heading = tr(loc, "确认删除该自定义快捷键？", "Delete custom keybind?");
                    let body = if loc.is_zh() {
                        format!(
                            "即将从 custom-binds.kdl 移除“{chord_del}”并校验重新加载 Niri 配置。"
                        )
                    } else {
                        format!(
                            "Remove \"{chord_del}\" from custom-binds.kdl and validate/reload Niri config?"
                        )
                    };
                    let accept = tr(loc, "删除快捷键", "Delete Keybind");

                    let chord_ok = chord_del.clone();
                    let rt_ok = rt_del.clone();
                    let coord_ok = coord_del.clone();
                    let custom_ok = Rc::clone(&custom_del);
                    let loading_ok = Rc::clone(&loading_del);
                    let busy_ok = Rc::clone(&busy_del);
                    let save_ok = save_del.clone();
                    let status_ok = status_del.clone();
                    let all_binds_ok = Rc::clone(&all_binds_del);
                    let hero_ok = hero_del.clone();
                    let pills_ok = Rc::clone(&pills_del);
                    let refresh_ok = Rc::clone(&refresh_del);
                    let conflict_ok = Rc::clone(&conflict_del);
                    let slot_ok = slot_del.clone();
                    let dir_ok = dir_del.clone();
                    let root_ok = root_del.clone();

                    confirm_destructive(Some(btn), heading, &body, accept, move || {
                        if rt_ok.read_only_mode || loading_ok.get() || busy_ok.get() {
                            return;
                        }
                        let mut next_entries = custom_ok.borrow().clone();
                        remove_custom_keybind_normalized(&mut next_entries, &chord_ok);
                        busy_ok.set(true);
                        if let Some(sb) = save_ok.upgrade() {
                            sb.set_sensitive(false);
                        }
                        if let Some(slot) = slot_ok.upgrade()
                            && let Some(ref cb) = *slot.borrow()
                        {
                            cb();
                        }
                        if let Some(st_lbl) = status_ok.upgrade() {
                            st_lbl.remove_css_class("error");
                            st_lbl.set_text(tr(
                                loc,
                                "正在校验并更新 custom-binds.kdl…",
                                "Validating and updating custom-binds.kdl…",
                            ));
                        }

                        let next_bg = next_entries.clone();
                        let dir_bg = dir_ok.clone();
                        let root_bg = root_ok.clone();
                        let niri_client = rt_ok.niri.clone();

                        let coord_done = coord_ok.clone();
                        let custom_done = Rc::clone(&custom_ok);
                        let busy_done = Rc::clone(&busy_ok);
                        let save_done = save_ok.clone();
                        let status_done = status_ok.clone();
                        let all_binds_done = Rc::clone(&all_binds_ok);
                        let hero_done = hero_ok.clone();
                        let pills_done = Rc::clone(&pills_ok);
                        let refresh_done = Rc::clone(&refresh_ok);
                        let conflict_done = Rc::clone(&conflict_ok);
                        let slot_done = slot_ok.clone();
                        let rt_done = rt_ok.clone();

                        coord_ok.spawn_scoped(
                            &rt_ok,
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
                                >((
                                    next_bg,
                                    reloaded_opt,
                                    parse_err,
                                    reload_err,
                                ))
                            },
                            move |res| {
                                busy_done.set(false);
                                if let Some(sb) = save_done.upgrade() {
                                    sb.set_sensitive(!rt_done.read_only_mode);
                                }
                                match res {
                                    Ok((saved_entries, reloaded_opt, parse_err, reload_err)) => {
                                        *custom_done.borrow_mut() = saved_entries;
                                        if let Some(reloaded) = reloaded_opt {
                                            let total = reloaded.len();
                                            *all_binds_done.borrow_mut() = reloaded;
                                            if let Some(hb) = hero_done.upgrade() {
                                                hb.set_text(&format_hero_shortcuts_badge(
                                                    total, loc,
                                                ));
                                            }
                                        }
                                        let mut warns = Vec::new();
                                        if let Some(e) = parse_err {
                                            warns.push(format!("parse: {e}"));
                                        }
                                        if let Some(e) = reload_err {
                                            warns.push(format!("reload: {e}"));
                                        }
                                        if warns.is_empty() {
                                            let msg = tr(
                                                loc,
                                                "已删除自定义快捷键并更新 Niri 配置。",
                                                "Deleted custom keybind and updated Niri config.",
                                            );
                                            if let Some(st_lbl) = status_done.upgrade() {
                                                st_lbl.remove_css_class("error");
                                                st_lbl.set_text(msg);
                                            }
                                            coord_done.toast(msg);
                                        } else {
                                            let base = tr(
                                                loc,
                                                "已更新 custom-binds.kdl，但重载或解析出现异常",
                                                "Updated custom-binds.kdl, but reload or re-parse failed",
                                            );
                                            let msg = format!("{base} ({})", warns.join("; "));
                                            if let Some(st_lbl) = status_done.upgrade() {
                                                st_lbl.add_css_class("error");
                                                st_lbl.set_text(&msg);
                                            }
                                            coord_done.toast(&msg);
                                        }
                                        if let Some(slot) = slot_done.upgrade()
                                            && let Some(ref cb) = *slot.borrow()
                                        {
                                            cb();
                                        }
                                        pills_done();
                                        refresh_done();
                                        conflict_done();
                                    }
                                    Err(err) => {
                                        let base = tr(
                                            loc,
                                            "删除自定义快捷键失败，已保留原有 custom-binds.kdl。",
                                            "Failed to remove custom keybind; custom-binds.kdl unchanged.",
                                        );
                                        let msg = format!("{base} ({err})");
                                        if let Some(st_lbl) = status_done.upgrade() {
                                            st_lbl.add_css_class("error");
                                            st_lbl.set_text(&msg);
                                        }
                                        coord_done.toast(&msg);
                                        if let Some(slot) = slot_done.upgrade()
                                            && let Some(ref cb) = *slot.borrow()
                                        {
                                            cb();
                                        }
                                    }
                                }
                            },
                        );
                    });
                });

                row.append(&del_btn);
                custom_list.append(&row);
            }
            list_w.append(&custom_list);
        })
    };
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

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_design::{UiLocale as DesignLocale, validate_single_language_copy};
    use std::path::PathBuf;

    #[test]
    fn chord_normalization_and_builtin_conflict_detection_work() {
        assert_eq!(normalize_chord_key("Shift+Mod+T"), "mod+shift+t");
        assert_eq!(normalize_chord_key("  Mod + Shift + t "), "mod+shift+t");

        let binds = vec![
            NiriKeybind {
                chord: "Mod+Space".into(),
                title: Some("Omni-Ray 启动器".into()),
                action: "spawn \"niridesk-ctl\" \"toggle\" \"launcher\"".into(),
                category: "apps".into(),
                allow_when_locked: false,
                repeat: None,
                cooldown_ms: None,
                source_file: PathBuf::from("conf/binds/apps.kdl"),
                line: 10,
            },
            NiriKeybind {
                chord: "Mod+Shift+T".into(),
                title: Some("Custom Term".into()),
                action: "spawn \"alacritty\"".into(),
                category: "custom".into(),
                allow_when_locked: false,
                repeat: None,
                cooldown_ms: None,
                source_file: PathBuf::from("conf/custom-binds.kdl"),
                line: 4,
            },
        ];

        let hit = find_conflicting_builtin_keybind(&binds, "mod+space").unwrap();
        assert_eq!(hit.chord, "Mod+Space");
        // Custom-binds entry is NOT flagged as a built-in conflict
        assert!(find_conflicting_builtin_keybind(&binds, "Shift+Mod+T").is_none());

        for loc in UiLocale::ALL {
            let (msg, is_builtin) = format_chord_conflict_hint(&binds, &[], "Mod+Space", loc).unwrap();
            assert!(is_builtin);
            assert_eq!(validate_single_language_copy(loc, &msg), Ok(()));
        }
    }

    #[test]
    fn normalized_chord_upsert_and_delete_deduplicate_entries() {
        let mut entries = vec![CustomKeybindEntry {
            chord: "Mod+Shift+T".into(),
            command: vec!["alacritty".into()],
            allow_when_locked: false,
            title: "Term".into(),
        }];

        // Updating with reordered modifiers/case MUST update in-place instead of appending.
        let replaced = upsert_custom_keybind_normalized(
            &mut entries,
            CustomKeybindEntry {
                chord: "Shift+Mod+T".into(),
                command: vec!["kitty".into()],
                allow_when_locked: true,
                title: "Kitty".into(),
            },
        );
        assert!(replaced);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].command, vec!["kitty"]);
        assert!(entries[0].allow_when_locked);

        // Distinct chord appends.
        let replaced_second = upsert_custom_keybind_normalized(
            &mut entries,
            CustomKeybindEntry {
                chord: "Mod+Alt+K".into(),
                command: vec!["foot".into()],
                allow_when_locked: false,
                title: String::new(),
            },
        );
        assert!(!replaced_second);
        assert_eq!(entries.len(), 2);

        // Deleting with lowercase/reordered chord removes the normalized match.
        assert!(remove_custom_keybind_normalized(&mut entries, "mod+shift+t"));
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].chord, "Mod+Alt+K");
        assert!(!remove_custom_keybind_normalized(&mut entries, "Mod+Unknown"));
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
                tr(loc, "启动命令（如：Alacritty）", "Command (e.g. alacritty)"),
                tr(loc, "快捷键说明（可选）", "Title (optional)"),
                tr(loc, "锁屏可用", "Allow Locked"),
                tr(loc, "校验并保存", "Validate & Save"),
                tr(loc, "删除", "Delete"),
                tr(
                    loc,
                    "写入 custom-binds.kdl 前将自动执行 Niri 配置语法校验，不会影响既有内置快捷键。",
                    "Validated against Niri config syntax before saving to custom-binds.kdl; built-in shortcuts stay intact.",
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
                    "自定义快捷键已通过 Niri 配置校验并保存至 custom-binds.kdl。",
                    "Custom keybind validated and saved to custom-binds.kdl.",
                ),
                tr(
                    loc,
                    "Niri 配置校验失败，已拦截写入并保留原有 custom-binds.kdl。",
                    "Niri config validation failed; custom-binds.kdl left unchanged.",
                ),
                tr(
                    loc,
                    "提示：该按键组合已存在自定义绑定，保存将更新其执行命令。",
                    "Note: this chord already exists in custom keybinds; saving will update it.",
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
