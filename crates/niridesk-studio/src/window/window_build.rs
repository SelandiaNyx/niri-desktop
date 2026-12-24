//! Main `build_studio_window` constructor assembling the header bar, fixed `240px` left
//! navigation rail, non-homogeneous content stack, nav history closures, and `Ctrl+K` overlay.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};

use super::ctrl_k_jump::install_ctrl_k_jump_overlay;
use super::nav_history::{
    CloseJumpFn, LEFT_RAIL_WIDTH, NavHistory, NavLocation, NavigateCardFn, RecordHistoryFn,
    RowTabMap, StudioShell, TabRowMap, compute_adaptive_window_size, domain_descriptor,
    format_back_button_tooltip, format_ipc_status_line, format_niri_version_badge,
    format_window_title,
};
use super::rebuild_ui::{RebuildUiCtx, build_rebuild_all_fn};
use super::wire_hooks::{WireHooksCtx, wire_studio_hooks};
use crate::domains::{DomainCoordinator, safe_icon, set_pointer};
use crate::runtime::{StudioInitialData, StudioRuntime};
use crate::search_jump::{JumpItem, build_jump_catalog};
use crate::style::{archetype_css_class, generate_studio_css};

/// Build the complete monitor-adaptive (`960×640..1280×840`) 11-page (`Home` + 10 domains)
/// `AdwApplicationWindow`.
pub fn build_studio_window(
    app: Option<&libadwaita::Application>,
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    initial_tab: StudioTab,
) -> StudioShell {
    let init_cfg = runtime.theme_state.borrow().clone();
    let init_loc = init_cfg.locale;
    let (init_w, init_h) = compute_adaptive_window_size();

    // Install Studio GTK 4.12+ flattened CssProvider at APPLICATION priority
    let css_provider = gtk4::CssProvider::new();
    css_provider.load_from_string(&generate_studio_css(&init_cfg.resolved));
    if let Some(display) = gdk4::Display::default() {
        gtk4::style_context_add_provider_for_display(
            &display,
            &css_provider,
            gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION + 10,
        );
    }

    let window = match app {
        Some(adw_app) => libadwaita::ApplicationWindow::builder()
            .application(adw_app)
            .title(format_window_title(init_loc))
            .default_width(init_w)
            .default_height(init_h)
            .build(),
        None => libadwaita::ApplicationWindow::builder()
            .title(format_window_title(init_loc))
            .default_width(init_w)
            .default_height(init_h)
            .build(),
    };
    window.add_css_class("nd-studio-window");
    window.add_css_class(archetype_css_class(init_cfg.resolved.corner_profile));
    {
        let prov_destroy = css_provider.clone();
        window.connect_destroy(move |_| {
            if let Some(display) = gdk4::Display::default() {
                gtk4::style_context_remove_provider_for_display(&display, &prov_destroy);
            }
        });
    }

    let overlay_host = gtk4::Overlay::new();
    overlay_host.set_hexpand(true);
    overlay_host.set_vexpand(true);

    let toast_overlay = libadwaita::ToastOverlay::new();
    toast_overlay.set_hexpand(true);
    toast_overlay.set_vexpand(true);
    toast_overlay.set_child(Some(&overlay_host));

    let coord = DomainCoordinator::new(toast_overlay.clone(), overlay_host.clone(), initial_tab);
    coord.set_locale(init_loc);
    coord.set_reduced_motion(init_cfg.reduced_motion);
    // Treat pre-hydrated snapshots (e.g. `StudioRuntime::initialize()` in `--self-test` /
    // screenshots) as already hydrated so Home secondary probes run right away without waiting
    // for a second rebuild pass; cold-start `initialize_fast()` sets this inside `apply_hydrated_fn`.
    coord.set_hydrated(initial.health_audit.is_some() || initial.telemetry.is_some());
    let data_state: Rc<RefCell<StudioInitialData>> = Rc::new(RefCell::new(initial.clone()));

    // Top HeaderBar inside AdwToolbarView
    let toolbar_view = libadwaita::ToolbarView::new();
    let header_bar = libadwaita::HeaderBar::new();
    header_bar.add_css_class("nd-studio-headerbar");

    let header_title_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let hdr_brand = gtk4::Label::new(Some("NiriDesk Studio"));
    hdr_brand.add_css_class("nd-overline");
    let hdr_sep = gtk4::Label::new(Some("/"));
    hdr_sep.add_css_class("nd-caption");
    let init_desc = domain_descriptor(initial_tab);
    let hdr_active_domain = gtk4::Label::new(Some(init_desc.title(init_loc)));
    hdr_active_domain.add_css_class("nd-nav-title");
    hdr_active_domain.set_tooltip_text(Some(init_desc.subtitle(init_loc)));
    header_title_box.set_tooltip_text(Some(init_desc.subtitle(init_loc)));
    header_title_box.append(&hdr_brand);
    header_title_box.append(&hdr_sep);
    header_title_box.append(&hdr_active_domain);
    header_bar.set_title_widget(Some(&header_title_box));

    let hdr_back_icon = safe_icon(Some("go-previous-symbolic"), "pan-start-symbolic");
    hdr_back_icon.set_pixel_size(16);
    let hdr_back_btn = gtk4::Button::builder().child(&hdr_back_icon).build();
    hdr_back_btn.add_css_class("nd-nav-back-btn");
    hdr_back_btn.set_sensitive(false);
    let init_back_tip = format_back_button_tooltip(None, init_loc);
    hdr_back_btn.set_tooltip_text(Some(&init_back_tip));
    hdr_back_btn.update_property(&[gtk4::accessible::Property::Label(&init_back_tip)]);
    header_bar.pack_start(&hdr_back_btn);

    let niri_badge = gtk4::Label::new(Some(&format_niri_version_badge(
        initial.niri_version.as_deref(),
        init_loc,
    )));
    niri_badge.add_css_class("nd-badge");
    niri_badge.add_css_class("nd-tabular");
    header_bar.pack_start(&niri_badge);

    let hdr_mode_tip = |mode: niridesk_design::ColorMode, loc: UiLocale| -> &'static str {
        if mode.is_dark() {
            tr(loc, "切换为浅色模式", "Switch to Light mode")
        } else {
            tr(loc, "切换为深色模式", "Switch to Dark mode")
        }
    };
    let hdr_mode_icon_name = |mode: niridesk_design::ColorMode| -> &'static str {
        if mode.is_dark() {
            "weather-clear-symbolic"
        } else {
            "weather-clear-night-symbolic"
        }
    };
    let init_mode = runtime.theme_state.borrow().mode;
    let hdr_quick_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let hdr_mode_icon = safe_icon(Some(hdr_mode_icon_name(init_mode)), "weather-clear-symbolic");
    hdr_mode_icon.set_pixel_size(15);
    let hdr_mode_btn = gtk4::Button::builder().child(&hdr_mode_icon).build();
    hdr_mode_btn.add_css_class("nd-header-icon-btn");
    let mode_tip = hdr_mode_tip(init_mode, init_loc);
    hdr_mode_btn.set_tooltip_text(Some(mode_tip));
    hdr_mode_btn.update_property(&[gtk4::accessible::Property::Label(mode_tip)]);
    set_pointer(&hdr_mode_btn);

    let hdr_loc_icon = safe_icon(
        Some("preferences-desktop-locale-symbolic"),
        "preferences-system-symbolic",
    );
    hdr_loc_icon.set_pixel_size(15);
    let hdr_loc_btn = gtk4::Button::builder().child(&hdr_loc_icon).build();
    hdr_loc_btn.add_css_class("nd-header-icon-btn");
    let loc_tip = tr(init_loc, "切换界面语言为英文", "Switch language to Chinese");
    hdr_loc_btn.set_tooltip_text(Some(loc_tip));
    hdr_loc_btn.update_property(&[gtk4::accessible::Property::Label(loc_tip)]);
    set_pointer(&hdr_loc_btn);

    hdr_quick_box.append(&hdr_mode_btn);
    hdr_quick_box.append(&hdr_loc_btn);
    header_bar.pack_end(&hdr_quick_box);

    toolbar_view.add_top_bar(&header_bar);

    // Main Asymmetric Split Body (Fixed `240px` Left Rail + Non-Homogeneous Content Stack)
    let split_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    split_box.set_hexpand(true);
    split_box.set_vexpand(true);

    // --- Left Architectural Navigation Rail (Fixed `240px`, invariant across ZH/EN) ---
    let left_rail = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    left_rail.add_css_class("nd-studio-rail");
    left_rail.set_size_request(LEFT_RAIL_WIDTH, -1);
    left_rail.set_hexpand(false);
    left_rail.set_vexpand(true);

    // Quick Search / Jump Trigger inside Left Rail
    let rail_jump_btn = gtk4::Button::new();
    rail_jump_btn.add_css_class("nd-jump-trigger");
    rail_jump_btn.set_focus_on_click(false);
    set_pointer(&rail_jump_btn);
    let rj_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let rj_icon = safe_icon(Some("system-search-symbolic"), "edit-find-symbolic");
    rj_icon.set_pixel_size(14);
    let rj_lbl = gtk4::Label::new(Some(tr(
        init_loc,
        "搜索设置或快捷键…",
        "Search settings...",
    )));
    rj_lbl.set_halign(gtk4::Align::Fill);
    rj_lbl.set_xalign(0.0);
    rj_lbl.set_hexpand(true);
    rj_lbl.set_single_line_mode(true);
    rj_lbl.set_ellipsize(pango::EllipsizeMode::End);
    rj_lbl.set_width_chars(1);
    let rj_kbd = gtk4::Label::new(Some("Ctrl+K"));
    rj_kbd.add_css_class("nd-kbd");
    rj_row.append(&rj_icon);
    rj_row.append(&rj_lbl);
    rj_row.append(&rj_kbd);
    rail_jump_btn.set_child(Some(&rj_row));
    left_rail.append(&rail_jump_btn);

    // Scrollable grouped Navigation List inside Left Rail (`Home` + 3 human sections)
    let nav_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .propagate_natural_width(false)
        .propagate_natural_height(false)
        .vexpand(true)
        .build();
    nav_scroll.set_margin_bottom(2);
    let nav_list = gtk4::ListBox::new();
    nav_list.add_css_class("nd-nav-list");
    nav_list.set_selection_mode(gtk4::SelectionMode::Browse);
    nav_list.set_valign(gtk4::Align::Start);
    nav_list.set_margin_bottom(4);
    nav_list.set_adjustment(Some(&nav_scroll.vadjustment()));
    nav_scroll.set_child(Some(&nav_list));
    left_rail.append(&nav_scroll);

    // Compact Single-Line Live Daemon Status Strip (24px)
    let footer_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    footer_line.add_css_class("nd-rail-status-line");
    footer_line.set_valign(gtk4::Align::Center);

    let footer_ipc_dot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    footer_ipc_dot.add_css_class("nd-status-dot");
    if initial.daemon_online {
        footer_ipc_dot.add_css_class("ok");
    }
    footer_ipc_dot.set_valign(gtk4::Align::Center);

    let ipc_init_txt = format_ipc_status_line(initial.daemon_online, initial.daemon_pid, init_loc);
    let footer_ipc_val = gtk4::Label::new(Some(&ipc_init_txt));
    footer_ipc_val.add_css_class("nd-caption");
    footer_ipc_val.add_css_class("nd-tabular");
    footer_ipc_val.set_halign(gtk4::Align::Fill);
    footer_ipc_val.set_xalign(0.0);
    footer_ipc_val.set_hexpand(true);
    footer_ipc_val.set_single_line_mode(true);
    footer_ipc_val.set_ellipsize(pango::EllipsizeMode::End);
    footer_ipc_val.set_width_chars(1);
    footer_ipc_val.set_tooltip_text(Some(&ipc_init_txt));

    footer_line.append(&footer_ipc_dot);
    footer_line.append(&footer_ipc_val);
    left_rail.append(&footer_line);

    // --- Right Content Stack (Non-Homogeneous so widest inactive domain NEVER stretches window!) ---
    let stack = gtk4::Stack::builder()
        .transition_type(if init_cfg.reduced_motion {
            gtk4::StackTransitionType::None
        } else {
            gtk4::StackTransitionType::Crossfade
        })
        .transition_duration(120)
        .hhomogeneous(false)
        .vhomogeneous(false)
        .hexpand(true)
        .vexpand(true)
        .build();

    split_box.append(&left_rail);
    split_box.append(&stack);
    toolbar_view.set_content(Some(&split_box));
    overlay_host.set_child(Some(&toolbar_view));
    window.set_content(Some(&toast_overlay));

    // Tab navigation synchronizer (row <-> tab resolution strictly via the maps below)
    let suppress_nav_signal = Rc::new(Cell::new(false));
    let row_tab_map: RowTabMap = Rc::new(RefCell::new(HashMap::new()));
    let tab_row_map: TabRowMap = Rc::new(RefCell::new(HashMap::new()));
    let hydrated_once = Rc::new(Cell::new(false));
    let pending_post_hydrate_card: Rc<RefCell<Option<(StudioTab, String)>>> =
        Rc::new(RefCell::new(None));
    let nav_history = Rc::new(RefCell::new(NavHistory::new(initial_tab)));
    let close_jump_slot: Rc<RefCell<Option<CloseJumpFn>>> = Rc::new(RefCell::new(None));
    let close_oobe_slot: Rc<RefCell<Option<CloseJumpFn>>> = Rc::new(RefCell::new(None));

    // Low-level tab switcher that updates visible stack page + rail selection WITHOUT pushing history
    // (used by internal locale/hydration rebuilds and Back/Forward history replay).
    let activate_tab_only_fn: Rc<dyn Fn(StudioTab)> = {
        let st = stack.clone();
        let nl = nav_list.clone();
        let active_ref = Rc::clone(&coord.active_tab);
        let hdr_lbl = hdr_active_domain.clone();
        let hdr_box = header_title_box.clone();
        let sup = Rc::clone(&suppress_nav_signal);
        let theme_ref = Rc::clone(&runtime.theme_state);
        let rows_ref = Rc::clone(&tab_row_map);

        Rc::new(move |tab: StudioTab| {
            {
                *active_ref.borrow_mut() = tab;
            }
            if st.child_by_name(tab.as_slug()).is_some() {
                st.set_visible_child_name(tab.as_slug());
            }
            let loc = theme_ref.borrow().locale;
            let desc = domain_descriptor(tab);
            hdr_lbl.set_text(desc.title(loc));
            hdr_lbl.set_tooltip_text(Some(desc.subtitle(loc)));
            hdr_box.set_tooltip_text(Some(desc.subtitle(loc)));
            let row_opt = rows_ref.borrow().get(&tab).cloned();
            if let Some(row) = row_opt {
                sup.set(true);
                nl.select_row(Some(&row));
                sup.set(false);
            }
        })
    };

    let sync_back_btn_fn: Rc<dyn Fn()> = {
        let btn = hdr_back_btn.clone();
        let hist_ref = Rc::clone(&nav_history);
        let theme_ref = Rc::clone(&runtime.theme_state);
        Rc::new(move || {
            let loc = theme_ref.borrow().locale;
            let (can_back, prev_tab) = {
                let h = hist_ref.borrow();
                (h.can_go_back(), h.back_target().map(|loc_item| loc_item.tab))
            };
            btn.set_sensitive(can_back);
            if can_back {
                set_pointer(&btn);
            } else {
                btn.set_cursor_from_name(None);
            }
            let tip = format_back_button_tooltip(prev_tab, loc);
            btn.set_tooltip_text(Some(&tip));
            btn.update_property(&[gtk4::accessible::Property::Label(&tip)]);
        })
    };
    sync_back_btn_fn();

    let record_history_fn: RecordHistoryFn = {
        let hist_ref = Rc::clone(&nav_history);
        let sync_btn = Rc::clone(&sync_back_btn_fn);
        Rc::new(move |tab: StudioTab, card_id: Option<&str>| {
            hist_ref
                .borrow_mut()
                .push(tab, card_id.map(ToOwned::to_owned));
            sync_btn();
        })
    };

    let switch_tab_fn: Rc<dyn Fn(StudioTab)> = {
        let act = Rc::clone(&activate_tab_only_fn);
        let rec = Rc::clone(&record_history_fn);
        let pending_ref = Rc::clone(&pending_post_hydrate_card);
        Rc::new(move |tab: StudioTab| {
            *pending_ref.borrow_mut() = None;
            rec(tab, None);
            act(tab);
        })
    };

    let navigate_card_fn: NavigateCardFn = {
        let act = Rc::clone(&activate_tab_only_fn);
        let hist_ref = Rc::clone(&nav_history);
        let sync_btn = Rc::clone(&sync_back_btn_fn);
        let coord_nav = coord.clone();
        let hydrated_ref = Rc::clone(&hydrated_once);
        let pending_ref = Rc::clone(&pending_post_hydrate_card);
        let close_slot = Rc::clone(&close_jump_slot);
        let close_oobe_s = Rc::clone(&close_oobe_slot);
        Rc::new(move |tab: StudioTab, card_id: &str, replace_initial: bool| {
            if let Some(ref close_fn) = *close_slot.borrow() {
                close_fn();
            }
            if let Some(ref close_oobe) = *close_oobe_s.borrow() {
                close_oobe();
            }
            {
                let mut h = hist_ref.borrow_mut();
                if replace_initial {
                    h.replace_current(tab, Some(card_id.to_string()));
                } else {
                    h.push(tab, Some(card_id.to_string()));
                }
            }
            act(tab);
            if !hydrated_ref.get() {
                *pending_ref.borrow_mut() = Some((tab, card_id.to_string()));
            }
            coord_nav.scroll_and_flash_card(card_id);
            sync_btn();
        })
    };

    let replay_history_target = {
        let act = Rc::clone(&activate_tab_only_fn);
        let coord_rep = coord.clone();
        let hydrated_ref = Rc::clone(&hydrated_once);
        let pending_ref = Rc::clone(&pending_post_hydrate_card);
        let close_slot = Rc::clone(&close_jump_slot);
        Rc::new(move |target: NavLocation| {
            if let Some(ref close_fn) = *close_slot.borrow() {
                close_fn();
            }
            act(target.tab);
            if !hydrated_ref.get() {
                *pending_ref.borrow_mut() =
                    target.card_id.as_ref().map(|c| (target.tab, c.clone()));
            }
            if let Some(ref cid) = target.card_id {
                coord_rep.scroll_and_flash_card(cid);
            }
        })
    };

    let go_back_fn: Rc<dyn Fn() -> bool> = {
        let hist_ref = Rc::clone(&nav_history);
        let replay = Rc::clone(&replay_history_target);
        let sync_btn = Rc::clone(&sync_back_btn_fn);
        Rc::new(move || {
            let target = {
                let mut h = hist_ref.borrow_mut();
                if h.replaying {
                    None
                } else if let Some(loc_entry) = h.go_back() {
                    h.replaying = true;
                    Some(loc_entry)
                } else {
                    None
                }
            };
            let Some(loc_entry) = target else {
                return false;
            };
            replay(loc_entry);
            hist_ref.borrow_mut().replaying = false;
            sync_btn();
            true
        })
    };

    let go_forward_fn: Rc<dyn Fn() -> bool> = {
        let hist_ref = Rc::clone(&nav_history);
        let replay = Rc::clone(&replay_history_target);
        let sync_btn = Rc::clone(&sync_back_btn_fn);
        Rc::new(move || {
            let target = {
                let mut h = hist_ref.borrow_mut();
                if h.replaying {
                    None
                } else if let Some(loc_entry) = h.go_forward() {
                    h.replaying = true;
                    Some(loc_entry)
                } else {
                    None
                }
            };
            let Some(loc_entry) = target else {
                return false;
            };
            replay(loc_entry);
            hist_ref.borrow_mut().replaying = false;
            sync_btn();
            true
        })
    };

    let can_go_back_fn: Rc<dyn Fn() -> bool> = {
        let hist_ref = Rc::clone(&nav_history);
        Rc::new(move || hist_ref.borrow().can_go_back())
    };
    let can_go_forward_fn: Rc<dyn Fn() -> bool> = {
        let hist_ref = Rc::clone(&nav_history);
        Rc::new(move || hist_ref.borrow().can_go_forward())
    };
    let history_len_fn: Rc<dyn Fn() -> usize> = {
        let hist_ref = Rc::clone(&nav_history);
        Rc::new(move || hist_ref.borrow().len())
    };

    {
        let gb = Rc::clone(&go_back_fn);
        hdr_back_btn.connect_clicked(move |_| {
            let _ = gb();
        });
    }

    {
        let nav_hook = Rc::clone(&navigate_card_fn);
        *coord.navigate_card_hook.borrow_mut() = Some(Box::new(move |tab, card_id| {
            nav_hook(tab, card_id, false);
        }));
    }

    {
        let sw = Rc::clone(&switch_tab_fn);
        let sup = Rc::clone(&suppress_nav_signal);
        let map = Rc::clone(&row_tab_map);
        nav_list.connect_row_selected(move |_, row_opt| {
            if sup.get() {
                return;
            }
            let tab_opt = row_opt.and_then(|row| map.borrow().get(&row.index()).copied());
            if let Some(tab) = tab_opt {
                sw(tab);
            }
        });
    }
    {
        // Keyboard activation (Enter/Space) on an already-selected row re-asserts the page;
        // header rows are non-activatable and absent from `map`, so they are ignored twice over.
        let sw = Rc::clone(&switch_tab_fn);
        let sup = Rc::clone(&suppress_nav_signal);
        let map = Rc::clone(&row_tab_map);
        nav_list.connect_row_activated(move |_, row| {
            if sup.get() {
                return;
            }
            let tab_opt = map.borrow().get(&row.index()).copied();
            if let Some(tab) = tab_opt {
                sw(tab);
            }
        });
    }

    // ========================================================================
    // Instant `Ctrl+K` Single-Language Command & Setting Jump Bar Overlay
    // ========================================================================
    let jump_catalog: Rc<RefCell<Vec<JumpItem>>> =
        Rc::new(RefCell::new(build_jump_catalog(&initial.keybinds)));
    let (toggle_jump_fn, refresh_jump_locale_fn, close_jump_fn) = install_ctrl_k_jump_overlay(
        &window,
        &overlay_host,
        &stack,
        &jump_catalog,
        &coord,
        &runtime.theme_state,
        Rc::clone(&activate_tab_only_fn),
        Rc::clone(&switch_tab_fn),
        Rc::clone(&navigate_card_fn),
        Rc::clone(&record_history_fn),
        Rc::clone(&go_back_fn),
        Rc::clone(&go_forward_fn),
        Rc::clone(&hydrated_once),
        Rc::clone(&pending_post_hydrate_card),
    );
    *close_jump_slot.borrow_mut() = Some(Rc::clone(&close_jump_fn));

    // First-Run OOBE Welcome Wizard overlay (auto-shown only on fresh first boot or `--welcome`)
    let oobe_handles = super::oobe_wizard::install_oobe_wizard_overlay(
        &window,
        &overlay_host,
        runtime,
        &data_state,
        &coord,
        Rc::clone(&navigate_card_fn),
        &close_jump_slot,
    );
    *close_oobe_slot.borrow_mut() = Some(Rc::clone(&oobe_handles.close_fn));
    {
        let open_oobe = Rc::clone(&oobe_handles.open_fn);
        *coord.open_oobe_hook.borrow_mut() = Some(Box::new(move || open_oobe(0)));
    }

    // Mouse Back / Forward side buttons (button 8 & button 9) via Capture-phase GestureClick
    {
        let mouse_nav = gtk4::GestureClick::new();
        mouse_nav.set_button(0);
        mouse_nav.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let gb = Rc::clone(&go_back_fn);
        let gf = Rc::clone(&go_forward_fn);
        let close_j = Rc::clone(&close_jump_fn);
        mouse_nav.connect_pressed(move |ctrl, _n_press, _x, _y| match ctrl.current_button() {
            8 => {
                ctrl.set_state(gtk4::EventSequenceState::Claimed);
                close_j();
                let _ = gb();
            }
            9 => {
                ctrl.set_state(gtk4::EventSequenceState::Claimed);
                close_j();
                let _ = gf();
            }
            _ => {}
        });
        window.add_controller(mouse_nav);
    }

    {
        let tj = Rc::clone(&toggle_jump_fn);
        let close_oobe_b = Rc::clone(&oobe_handles.close_fn);
        rail_jump_btn.connect_clicked(move |_| {
            close_oobe_b();
            tj(None);
        });
    }

    let rebuild_all_fn = build_rebuild_all_fn(RebuildUiCtx {
        window: &window,
        stack: &stack,
        nav_list: &nav_list,
        suppress_nav_signal: &suppress_nav_signal,
        row_tab_map: &row_tab_map,
        tab_row_map: &tab_row_map,
        coord: &coord,
        runtime,
        data_state: &data_state,
        css_provider: &css_provider,
        activate_tab_only_fn: &activate_tab_only_fn,
        sync_back_btn_fn: &sync_back_btn_fn,
        jump_catalog: &jump_catalog,
        refresh_jump_locale_fn: &refresh_jump_locale_fn,
        refresh_oobe_locale_fn: &oobe_handles.refresh_locale_fn,
        hdr_brand: &hdr_brand,
        niri_badge: &niri_badge,
        hdr_mode_btn: &hdr_mode_btn,
        hdr_mode_icon: &hdr_mode_icon,
        hdr_loc_btn: &hdr_loc_btn,
        rj_lbl: &rj_lbl,
        footer_ipc_dot: &footer_ipc_dot,
        footer_ipc_val: &footer_ipc_val,
    });

    let wired = wire_studio_hooks(WireHooksCtx {
        window: &window,
        stack: &stack,
        coord: &coord,
        runtime,
        data_state: &data_state,
        rebuild_all_fn: &rebuild_all_fn,
        activate_tab_only_fn: &activate_tab_only_fn,
        sync_back_btn_fn: &sync_back_btn_fn,
        jump_catalog: &jump_catalog,
        hydrated_once: &hydrated_once,
        pending_post_hydrate_card: &pending_post_hydrate_card,
        close_jump_slot: &close_jump_slot,
        niri_badge: &niri_badge,
        footer_ipc_dot: &footer_ipc_dot,
        footer_ipc_val: &footer_ipc_val,
        hdr_mode_btn: &hdr_mode_btn,
        hdr_loc_btn: &hdr_loc_btn,
    });

    StudioShell {
        window,
        stack,
        nav_list,
        coord,
        css_provider,
        switch_tab_fn,
        navigate_card_fn,
        go_back_fn,
        go_forward_fn,
        can_go_back_fn,
        can_go_forward_fn,
        history_len_fn,
        toggle_jump_fn,
        open_oobe_fn: oobe_handles.open_fn,
        close_oobe_fn: oobe_handles.close_fn,
        is_oobe_open_fn: oobe_handles.is_open_fn,
        set_locale_fn: wired.set_locale_fn,
        apply_hydrated_fn: wired.apply_hydrated_fn,
    }
}
