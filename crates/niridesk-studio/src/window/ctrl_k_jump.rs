//! Instant `Ctrl+K` command & setting jump overlay, digit shortcut mapping, and
//! visible search-entry discovery.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};

use super::nav_history::{
    CloseJumpFn, NavigateCardFn, RecordHistoryFn, RefreshJumpLocaleFn, ToggleJumpFn,
};
use crate::domains::{DomainCoordinator, configure_ellipsize, set_pointer};
use crate::search_jump::{JumpAction, JumpItem, ScoredJumpItem, search_jump_catalog};

pub(crate) fn tab_for_digit_shortcut(keyval: gdk4::Key) -> Option<StudioTab> {
    match keyval {
        gdk4::Key::_1 | gdk4::Key::KP_1 => Some(StudioTab::Appearance),
        gdk4::Key::_2 | gdk4::Key::KP_2 => Some(StudioTab::Wallpapers),
        gdk4::Key::_3 | gdk4::Key::KP_3 => Some(StudioTab::DisplayInput),
        gdk4::Key::_4 | gdk4::Key::KP_4 => Some(StudioTab::AudioCapture),
        gdk4::Key::_5 | gdk4::Key::KP_5 => Some(StudioTab::NetworkRemote),
        gdk4::Key::_6 | gdk4::Key::KP_6 => Some(StudioTab::PerformanceGaming),
        gdk4::Key::_7 | gdk4::Key::KP_7 => Some(StudioTab::StorageServices),
        gdk4::Key::_8 | gdk4::Key::KP_8 => Some(StudioTab::PackagesSecurity),
        gdk4::Key::_9 | gdk4::Key::KP_9 => Some(StudioTab::NotificationsKeybinds),
        gdk4::Key::_0 | gdk4::Key::KP_0 => Some(StudioTab::ConfigsAudit),
        _ => None,
    }
}

fn find_visible_search_entry(root: &gtk4::Widget) -> Option<gtk4::SearchEntry> {
    if !root.is_visible() {
        return None;
    }
    if let Some(se) = root.downcast_ref::<gtk4::SearchEntry>()
        && se.is_sensitive()
    {
        return Some(se.clone());
    }
    let mut child = root.first_child();
    while let Some(c) = child {
        if let Some(found) = find_visible_search_entry(&c) {
            return Some(found);
        }
        child = c.next_sibling();
    }
    None
}

#[allow(clippy::too_many_arguments)]
pub(super) fn install_ctrl_k_jump_overlay(
    window: &libadwaita::ApplicationWindow,
    overlay_host: &gtk4::Overlay,
    stack: &gtk4::Stack,
    catalog: &Rc<RefCell<Vec<JumpItem>>>,
    coord: &DomainCoordinator,
    theme_state: &Rc<RefCell<crate::runtime::ActiveThemeConfig>>,
    activate_tab_fn: Rc<dyn Fn(StudioTab)>,
    switch_tab_fn: Rc<dyn Fn(StudioTab)>,
    navigate_card_fn: NavigateCardFn,
    record_history_fn: RecordHistoryFn,
    go_back_fn: Rc<dyn Fn() -> bool>,
    go_forward_fn: Rc<dyn Fn() -> bool>,
    hydrated_once: Rc<Cell<bool>>,
    pending_post_hydrate_card: Rc<RefCell<Option<(StudioTab, String)>>>,
) -> (ToggleJumpFn, RefreshJumpLocaleFn, CloseJumpFn) {
    let init_loc = theme_state.borrow().locale;

    let scrim = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    scrim.add_css_class("nd-jump-scrim");
    scrim.set_hexpand(true);
    scrim.set_vexpand(true);
    scrim.set_visible(false);

    let dialog = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    dialog.add_css_class("nd-jump-dialog");
    dialog.set_halign(gtk4::Align::Center);
    dialog.set_valign(gtk4::Align::Start);
    dialog.set_size_request(620, -1);

    let header_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let title_lbl = gtk4::Label::new(Some(tr(
        init_loc,
        "全局设置与快捷键跳转",
        "Command & Setting Quick Jump",
    )));
    title_lbl.add_css_class("nd-overline");
    title_lbl.set_halign(gtk4::Align::Start);
    title_lbl.set_hexpand(true);
    let esc_hint = gtk4::Label::new(Some(tr(
        init_loc,
        "上下键选择 · Enter 跳转 · Esc 关闭",
        "Up/Down Select · Enter Jump · Esc Close",
    )));
    esc_hint.add_css_class("nd-caption");
    header_row.append(&title_lbl);
    header_row.append(&esc_hint);

    let search_entry = gtk4::SearchEntry::builder()
        .placeholder_text(tr(
            init_loc,
            "输入关键词搜索设置、主题预设或快捷键（如：VRR、护眼、显存、PipeWire）",
            "Search settings, theme presets, or shortcuts (e.g. VRR, audio, wallpaper, audit)",
        ))
        .hexpand(true)
        .build();
    search_entry.add_css_class("nd-omniray-entry");

    let results_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(280)
        .max_content_height(340)
        .hexpand(true)
        .build();

    let results_list = gtk4::ListBox::new();
    results_list.add_css_class("nd-jump-list");
    results_list.set_selection_mode(gtk4::SelectionMode::Single);
    results_scroll.set_child(Some(&results_list));

    dialog.append(&header_row);
    dialog.append(&search_entry);
    dialog.append(&results_scroll);

    let dialog_revealer = gtk4::Revealer::builder()
        .transition_type(gtk4::RevealerTransitionType::Crossfade)
        .transition_duration(if theme_state.borrow().reduced_motion {
            0
        } else {
            110
        })
        .reveal_child(false)
        .halign(gtk4::Align::Center)
        .valign(gtk4::Align::Start)
        .child(&dialog)
        .build();
    scrim.append(&dialog_revealer);
    overlay_host.add_overlay(&scrim);

    let prev_focus: Rc<RefCell<Option<gtk4::Widget>>> = Rc::new(RefCell::new(None));
    let close_jump: Rc<dyn Fn()> = {
        let scrim_c = scrim.downgrade();
        let rev_c = dialog_revealer.downgrade();
        let prev_c = Rc::clone(&prev_focus);
        Rc::new(move || {
            let (Some(scrim_w), Some(rev_w)) = (scrim_c.upgrade(), rev_c.upgrade()) else {
                return;
            };
            if !scrim_w.is_visible() {
                return;
            }
            rev_w.set_reveal_child(false);
            scrim_w.set_visible(false);
            if let Some(w) = prev_c.borrow_mut().take()
                && w.is_mapped()
                && w.is_sensitive()
            {
                let _ = w.grab_focus();
            }
        })
    };

    // Dismiss Jump Bar when clicking the translucent scrim outside `dialog`.
    {
        let click = gtk4::GestureClick::new();
        let scrim_click = scrim.clone();
        let dialog_bounds = dialog.clone();
        let close_c = Rc::clone(&close_jump);
        click.connect_released(move |_, _, x, y| {
            let inside = dialog_bounds
                .compute_bounds(&scrim_click)
                .is_some_and(|b| b.contains_point(&gtk4::graphene::Point::new(x as f32, y as f32)));
            if !inside {
                close_c();
            }
        });
        scrim.add_controller(click);
    }

    let current_hits: Rc<RefCell<Vec<ScoredJumpItem>>> = Rc::new(RefCell::new(Vec::new()));

    let execute_hit: Rc<dyn Fn(usize)> = {
        let hits_ref = Rc::clone(&current_hits);
        let scrim_c = scrim.downgrade();
        let rev_c = dialog_revealer.downgrade();
        let prev_c = Rc::clone(&prev_focus);
        let act_c = Rc::clone(&activate_tab_fn);
        let nav_c = Rc::clone(&navigate_card_fn);
        let rec_c = Rc::clone(&record_history_fn);
        let coord_c = coord.clone();
        let hydrated_c = Rc::clone(&hydrated_once);
        let pending_c = Rc::clone(&pending_post_hydrate_card);

        Rc::new(move |idx: usize| {
            let action_opt = hits_ref.borrow().get(idx).map(|s| s.item.action.clone());
            let Some(action) = action_opt else {
                return;
            };
            // Reset Revealer state alongside scrim visibility so subsequent Ctrl+K opens
            // replay the crossfade transition cleanly instead of popping in abruptly.
            if let Some(rev) = rev_c.upgrade() {
                rev.set_reveal_child(false);
            }
            if let Some(scrim_w) = scrim_c.upgrade() {
                scrim_w.set_visible(false);
            }
            *prev_c.borrow_mut() = None;

            match action {
                JumpAction::NavigateCard { tab, card_id } => {
                    nav_c(tab, card_id, false);
                }
                JumpAction::ApplyThemePreset { preset_id } => {
                    rec_c(StudioTab::Appearance, Some("appearance-presets"));
                    act_c(StudioTab::Appearance);
                    if !hydrated_c.get() {
                        *pending_c.borrow_mut() =
                            Some((StudioTab::Appearance, "appearance-presets".to_string()));
                    }
                    let hook = coord_c.apply_preset_hook.borrow().clone();
                    if let Some(hook) = hook {
                        hook(preset_id);
                    }
                    coord_c.scroll_and_flash_card("appearance-presets");
                }
                JumpAction::InspectKeybind { chord } => {
                    rec_c(StudioTab::NotificationsKeybinds, Some("keybinds-table"));
                    act_c(StudioTab::NotificationsKeybinds);
                    if !hydrated_c.get() {
                        *pending_c.borrow_mut() = Some((
                            StudioTab::NotificationsKeybinds,
                            "keybinds-table".to_string(),
                        ));
                    }
                    let hook = coord_c.inspect_keybind_hook.borrow().clone();
                    if let Some(hook) = hook {
                        hook(&chord);
                    } else {
                        coord_c.scroll_and_flash_card("keybinds-table");
                    }
                }
            }
        })
    };

    let repopulate_jump_list: Rc<dyn Fn(&str)> = {
        let cat = Rc::clone(catalog);
        let list_w = results_list.clone();
        let hits_ref = Rc::clone(&current_hits);
        let theme_ref = Rc::clone(theme_state);

        Rc::new(move |query: &str| {
            let loc = theme_ref.borrow().locale;
            while let Some(c) = list_w.first_child() {
                list_w.remove(&c);
            }
            let ranked = search_jump_catalog(&cat.borrow(), query, 14);
            if ranked.is_empty() {
                let empty_row = gtk4::ListBoxRow::new();
                empty_row.set_selectable(false);
                empty_row.set_activatable(false);
                empty_row.set_focusable(false);
                let empty_box = crate::domains::build_empty_state(
                    "system-search-symbolic",
                    tr(loc, "未找到匹配的设置或快捷键", "No Matching Settings Found"),
                    tr(
                        loc,
                        "请尝试输入更短的关键词，例如：侧栏、悬浮岛、护眼、PipeWire 或快捷键名称。",
                        "Try a shorter keyword such as rail, islands, audio, VRR, or a shortcut name.",
                    ),
                );
                empty_row.set_child(Some(&empty_box));
                list_w.append(&empty_row);
                *hits_ref.borrow_mut() = ranked;
                return;
            }
            for scored in &ranked {
                let row = gtk4::ListBoxRow::new();
                set_pointer(&row);
                let hbox = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);

                let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                text_col.set_hexpand(true);

                let top_lbl = gtk4::Label::new(Some(scored.item.title(loc)));
                top_lbl.add_css_class("nd-nav-title");
                top_lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&top_lbl, 52);

                let sub_lbl = gtk4::Label::new(Some(scored.item.subtitle(loc)));
                sub_lbl.add_css_class("nd-caption");
                sub_lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&sub_lbl, 64);

                text_col.append(&top_lbl);
                text_col.append(&sub_lbl);

                let badge = gtk4::Label::new(Some(scored.item.badge(loc)));
                badge.add_css_class("nd-badge");
                badge.add_css_class("nd-badge-accent");
                badge.set_valign(gtk4::Align::Center);

                hbox.append(&text_col);
                hbox.append(&badge);
                row.set_child(Some(&hbox));
                list_w.append(&row);
            }

            if let Some(first) = list_w.row_at_index(0) {
                list_w.select_row(Some(&first));
            }
            *hits_ref.borrow_mut() = ranked;
        })
    };

    {
        let repop = Rc::clone(&repopulate_jump_list);
        search_entry.connect_search_changed(move |entry| {
            repop(&entry.text());
        });
    }
    {
        let exec = Rc::clone(&execute_hit);
        results_list.connect_row_activated(move |_, row| {
            if let Ok(idx) = usize::try_from(row.index()) {
                exec(idx);
            }
        });
    }
    {
        let exec = Rc::clone(&execute_hit);
        let list_w = results_list.clone();
        search_entry.connect_activate(move |_| {
            let idx = list_w
                .selected_row()
                .and_then(|r| usize::try_from(r.index()).ok())
                .unwrap_or(0);
            exec(idx);
        });
    }

    // Up / Down / Escape key navigation inside search entry
    {
        let key_ctrl = gtk4::EventControllerKey::new();
        key_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let list_w = results_list;
        let scroll_w = results_scroll;
        let close_esc = Rc::clone(&close_jump);
        let hits_ref = Rc::clone(&current_hits);

        key_ctrl.connect_key_pressed(move |_, keyval, _, _| {
            if keyval == gdk4::Key::Escape {
                close_esc();
                return glib::Propagation::Stop;
            }
            if keyval == gdk4::Key::Down || keyval == gdk4::Key::Up {
                let len = hits_ref.borrow().len() as i32;
                if len > 0 {
                    let cur = list_w.selected_row().map_or(0, |r| r.index());
                    let next = if keyval == gdk4::Key::Down {
                        (cur + 1).rem_euclid(len)
                    } else {
                        (cur - 1).rem_euclid(len)
                    };
                    if let Some(r) = list_w.row_at_index(next) {
                        list_w.select_row(Some(&r));
                        if let Some(bounds) = r.compute_bounds(&list_w) {
                            let vadj = scroll_w.vadjustment();
                            let top = f64::from(bounds.y());
                            let bottom = top + f64::from(bounds.height());
                            let view_top = vadj.value();
                            let view_bottom = view_top + vadj.page_size();
                            if top < view_top {
                                vadj.set_value(top.max(0.0));
                            } else if bottom > view_bottom && vadj.page_size() > 0.0 {
                                vadj.set_value((bottom - vadj.page_size()).max(0.0));
                            }
                        }
                    }
                }
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        search_entry.add_controller(key_ctrl);
    }

    let refresh_locale_fn: Rc<dyn Fn(UiLocale)> = {
        let t_w = title_lbl;
        let e_w = esc_hint;
        let s_w = search_entry.clone();
        let repop = Rc::clone(&repopulate_jump_list);

        Rc::new(move |loc: UiLocale| {
            t_w.set_text(tr(
                loc,
                "全局设置与快捷键跳转",
                "Command & Setting Quick Jump",
            ));
            e_w.set_text(tr(
                loc,
                "上下键选择 · Enter 跳转 · Esc 关闭",
                "Up/Down Select · Enter Jump · Esc Close",
            ));
            s_w.set_placeholder_text(Some(tr(
                loc,
                "输入关键词搜索设置、主题预设或快捷键（如：VRR、护眼、显存、PipeWire）",
                "Search settings, theme presets, or shortcuts (e.g. VRR, audio, wallpaper, audit)",
            )));
            repop(&s_w.text());
        })
    };

    let toggle_fn: ToggleJumpFn = {
        let win_f = window.downgrade();
        let scrim_t = scrim.downgrade();
        let rev_t = dialog_revealer.downgrade();
        let theme_t = Rc::clone(theme_state);
        let entry_t = search_entry.downgrade();
        let repop = Rc::clone(&repopulate_jump_list);
        let prev_f = Rc::clone(&prev_focus);
        let close_t = Rc::clone(&close_jump);

        Rc::new(move |seed_query: Option<&str>| {
            let (Some(win_now), Some(scrim_now), Some(rev_now), Some(entry_now)) = (
                win_f.upgrade(),
                scrim_t.upgrade(),
                rev_t.upgrade(),
                entry_t.upgrade(),
            ) else {
                return;
            };
            let dur = if theme_t.borrow().reduced_motion { 0 } else { 110 };
            rev_now.set_transition_duration(dur);
            if let Some(q) = seed_query {
                if !scrim_now.is_visible() {
                    *prev_f.borrow_mut() = gtk4::prelude::GtkWindowExt::focus(&win_now);
                }
                scrim_now.set_visible(true);
                rev_now.set_reveal_child(true);
                entry_now.set_text(q);
                repop(q);
                let _ = entry_now.grab_focus();
                return;
            }
            let next_vis = !scrim_now.is_visible();
            if next_vis {
                *prev_f.borrow_mut() = gtk4::prelude::GtkWindowExt::focus(&win_now);
                scrim_now.set_visible(true);
                rev_now.set_reveal_child(true);
                entry_now.set_text("");
                repop("");
                let _ = entry_now.grab_focus();
            } else {
                close_t();
            }
        })
    };

    // Global window shortcut controller (`Ctrl+K`, `Ctrl+F`, `Ctrl+1..0`, `Alt+1..0`, `Alt+Left/Right`, `Alt+Home`, `Escape`)
    {
        let win_keys = gtk4::EventControllerKey::new();
        win_keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let tj = Rc::clone(&toggle_fn);
        let sw = switch_tab_fn;
        let gb = go_back_fn;
        let gf = go_forward_fn;
        let scrim_w = scrim.downgrade();
        let close_w = Rc::clone(&close_jump);
        let stack_w = stack.downgrade();

        win_keys.connect_key_pressed(move |_, keyval, _, state| {
            let ctrl = state.contains(gdk4::ModifierType::CONTROL_MASK);
            let alt = state.contains(gdk4::ModifierType::ALT_MASK);
            let super_mod = state.contains(gdk4::ModifierType::SUPER_MASK);
            let scrim_vis = scrim_w.upgrade().is_some_and(|s| s.is_visible());

            if ctrl && !alt && (keyval == gdk4::Key::k || keyval == gdk4::Key::K) {
                tj(None);
                return glib::Propagation::Stop;
            }
            if ctrl && !alt && (keyval == gdk4::Key::f || keyval == gdk4::Key::F) {
                if !scrim_vis
                    && let Some(st) = stack_w.upgrade()
                    && let Some(vis_page) = st.visible_child()
                    && let Some(se) = find_visible_search_entry(&vis_page)
                {
                    let _ = se.grab_focus();
                    return glib::Propagation::Stop;
                }
                tj(None);
                return glib::Propagation::Stop;
            }
            if keyval == gdk4::Key::Escape && scrim_vis {
                close_w();
                return glib::Propagation::Stop;
            }
            if ((ctrl && !alt) || (alt && !ctrl))
                && !super_mod
                && !scrim_vis
                && let Some(t) = tab_for_digit_shortcut(keyval)
            {
                sw(t);
                return glib::Propagation::Stop;
            }
            if alt && !ctrl && !super_mod && !scrim_vis {
                if keyval == gdk4::Key::Left || keyval == gdk4::Key::KP_Left {
                    let _ = gb();
                    return glib::Propagation::Stop;
                }
                if keyval == gdk4::Key::Right || keyval == gdk4::Key::KP_Right {
                    let _ = gf();
                    return glib::Propagation::Stop;
                }
            }
            // `Alt+Home` -> Overview. Deliberately NOT `Ctrl+Home`, which text editors (config
            // editor `TextView`) need for "jump to document start".
            if alt
                && !ctrl
                && !super_mod
                && !scrim_vis
                && (keyval == gdk4::Key::Home || keyval == gdk4::Key::KP_Home)
            {
                sw(StudioTab::Home);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        window.add_controller(win_keys);
    }

    (toggle_fn, refresh_locale_fn, close_jump)
}
