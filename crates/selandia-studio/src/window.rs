//! `1120×760` Editorial Asymmetric `AdwApplicationWindow` (`com.selandianyx.Studio`):
//! - `236px` Left Architectural Navigation Rail with the 6 Orthogonal Domains + live Footer Card
//! - Instant `Ctrl+K` Bilingual Command & Setting Jump Bar overlay
//! - `WidgetPaintable` + GSK `render_texture` + `gdk4::Texture::save_to_png` pixel-exact domain capture

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gdk4::prelude::*;
use gtk4::gsk::prelude::*;
use libadwaita::prelude::*;
use selandia_design::CornerProfile;
use selandia_ipc::{DaemonRequest, DaemonResponse, IpcClient, StudioTab};

use crate::STUDIO_DOMAINS;
use crate::domains::DomainCoordinator;
use crate::domains::audio_streams::build_audio_streams_domain;
use crate::domains::display_layout::build_display_layout_domain;
use crate::domains::keybinds_config::build_keybinds_config_domain;
use crate::domains::network_bluetooth::build_network_bluetooth_domain;
use crate::domains::performance_hardware::build_performance_hardware_domain;
use crate::domains::visual_themes::build_visual_themes_domain;
use crate::domains::{configure_ellipsize, set_pointer};
use crate::runtime::{StudioInitialData, StudioRuntime};
use crate::search_jump::{
    JumpAction, JumpItem, ScoredJumpItem, build_jump_catalog, search_jump_catalog,
};
use crate::style::{archetype_css_class, archetype_labels, generate_studio_css};

pub const STUDIO_WINDOW_WIDTH: i32 = 1120;
pub const STUDIO_WINDOW_HEIGHT: i32 = 760;
pub const LEFT_RAIL_WIDTH: i32 = 236;

pub type ToggleJumpFn = Rc<dyn Fn(Option<&str>)>;
type ScreenshotStep = (&'static str, Box<dyn Fn(&StudioShell, &StudioRuntime)>);

/// Live handle to the constructed Studio window, domain switcher, and `Ctrl+K` Jump Bar.
#[derive(Clone)]
pub struct StudioShell {
    pub window: libadwaita::ApplicationWindow,
    pub stack: gtk4::Stack,
    pub nav_list: gtk4::ListBox,
    pub coord: DomainCoordinator,
    pub css_provider: gtk4::CssProvider,
    switch_tab_fn: Rc<dyn Fn(StudioTab)>,
    toggle_jump_fn: ToggleJumpFn,
}

impl StudioShell {
    pub fn switch_tab(&self, tab: StudioTab) {
        (self.switch_tab_fn)(tab);
    }

    pub fn open_jump_bar(&self, query: Option<&str>) {
        (self.toggle_jump_fn)(query);
    }

    /// Recursively count all GTK4 widgets inside the Studio window tree.
    pub fn total_widget_count(&self) -> usize {
        count_widgets_recursive(self.window.upcast_ref::<gtk4::Widget>())
    }
}

pub fn count_widgets_recursive(root: &gtk4::Widget) -> usize {
    let mut total = 1_usize;
    let mut child_opt = root.first_child();
    while let Some(child) = child_opt {
        total += count_widgets_recursive(&child);
        child_opt = child.next_sibling();
    }
    total
}

/// Build the complete `1120×760` 6-Domain Spatial Studio `AdwApplicationWindow`.
pub fn build_studio_window(
    app: Option<&libadwaita::Application>,
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    initial_tab: StudioTab,
) -> StudioShell {
    let init_cfg = runtime.theme_state.borrow().clone();

    // Install Studio GTK 4.24.2 CssProvider at APPLICATION priority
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
            .title("Selandia Studio · 夜序空间控制中心")
            .default_width(STUDIO_WINDOW_WIDTH)
            .default_height(STUDIO_WINDOW_HEIGHT)
            .build(),
        None => libadwaita::ApplicationWindow::builder()
            .title("Selandia Studio · 夜序空间控制中心")
            .default_width(STUDIO_WINDOW_WIDTH)
            .default_height(STUDIO_WINDOW_HEIGHT)
            .build(),
    };
    window.add_css_class("nyx-studio-window");
    window.add_css_class(archetype_css_class(init_cfg.resolved.corner_profile));

    let overlay_host = gtk4::Overlay::new();
    overlay_host.set_hexpand(true);
    overlay_host.set_vexpand(true);

    let coord = DomainCoordinator::new(overlay_host.clone(), initial_tab);

    // Top HeaderBar inside AdwToolbarView
    let toolbar_view = libadwaita::ToolbarView::new();
    let header_bar = libadwaita::HeaderBar::new();
    header_bar.add_css_class("nyx-studio-headerbar");

    let header_title_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let hdr_brand = gtk4::Label::new(Some("SELANDIA NYX STUDIO"));
    hdr_brand.add_css_class("nyx-overline");
    let hdr_sep = gtk4::Label::new(Some("//"));
    hdr_sep.add_css_class("nyx-caption");
    let hdr_active_domain = gtk4::Label::new(Some("视觉与建筑主题"));
    hdr_active_domain.add_css_class("nyx-nav-title");
    header_title_box.append(&hdr_brand);
    header_title_box.append(&hdr_sep);
    header_title_box.append(&hdr_active_domain);
    header_bar.set_title_widget(Some(&header_title_box));

    let niri_ver_txt = initial
        .niri_version
        .as_deref()
        .map(|v| format!("Niri {v}"))
        .unwrap_or_else(|| "Niri 26.04 Wayland".into());
    let niri_badge = gtk4::Label::new(Some(&niri_ver_txt));
    niri_badge.add_css_class("nyx-badge");
    niri_badge.add_css_class("nyx-tabular");
    header_bar.pack_start(&niri_badge);

    let hdr_jump_btn = gtk4::Button::with_label("⌘ 全局跳转  Ctrl+K");
    hdr_jump_btn.add_css_class("nyx-pill-btn");
    set_pointer(&hdr_jump_btn);
    header_bar.pack_end(&hdr_jump_btn);

    toolbar_view.add_top_bar(&header_bar);

    // Main Asymmetric Split Body (`236px` Left Architectural Rail + Content Stack)
    let split_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    split_box.set_hexpand(true);
    split_box.set_vexpand(true);

    // --- Left Architectural Navigation Rail (`236px`) ---
    let left_rail = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    left_rail.add_css_class("nyx-studio-rail");
    left_rail.set_size_request(LEFT_RAIL_WIDTH, -1);
    left_rail.set_vexpand(true);

    let brand_card = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
    brand_card.add_css_class("nyx-rail-brand-box");
    let brand_top = gtk4::Label::new(Some("NYX SPATIAL STUDIO"));
    brand_top.add_css_class("nyx-overline");
    brand_top.set_halign(gtk4::Align::Start);
    let brand_sub = gtk4::Label::new(Some("6 大正交控制域 · 取代 25 页旧面板"));
    brand_sub.add_css_class("nyx-caption");
    brand_sub.set_halign(gtk4::Align::Start);
    brand_card.append(&brand_top);
    brand_card.append(&brand_sub);
    left_rail.append(&brand_card);

    // Quick Search / Jump Trigger inside Left Rail
    let rail_jump_btn = gtk4::Button::new();
    rail_jump_btn.add_css_class("nyx-jump-trigger");
    set_pointer(&rail_jump_btn);
    let rj_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let rj_icon = gtk4::Image::from_icon_name("system-search-symbolic");
    let rj_lbl = gtk4::Label::new(Some("搜索设置 / 快捷键…"));
    rj_lbl.set_halign(gtk4::Align::Start);
    rj_lbl.set_hexpand(true);
    let rj_kbd = gtk4::Label::new(Some("Ctrl+K"));
    rj_kbd.add_css_class("nyx-kbd");
    rj_row.append(&rj_icon);
    rj_row.append(&rj_lbl);
    rj_row.append(&rj_kbd);
    rail_jump_btn.set_child(Some(&rj_row));
    left_rail.append(&rail_jump_btn);

    // 6 Orthogonal Domain Rows
    let nav_list = gtk4::ListBox::new();
    nav_list.add_css_class("nyx-nav-list");
    nav_list.set_selection_mode(gtk4::SelectionMode::Browse);
    nav_list.set_vexpand(true);

    for (idx, desc) in STUDIO_DOMAINS.iter().enumerate() {
        let row = gtk4::ListBoxRow::new();
        row.set_selectable(true);
        set_pointer(&row);

        let item_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 9);
        item_box.add_css_class("nyx-nav-row");

        let idx_lbl = gtk4::Label::new(Some(&format!("{:02}", idx + 1)));
        idx_lbl.add_css_class("nyx-nav-index");
        idx_lbl.set_valign(gtk4::Align::Center);

        let icon = gtk4::Image::from_icon_name(desc.icon_name);
        icon.set_valign(gtk4::Align::Center);

        let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
        text_col.set_hexpand(true);

        let title = gtk4::Label::new(Some(desc.title_zh));
        title.add_css_class("nyx-nav-title");
        title.set_halign(gtk4::Align::Start);
        configure_ellipsize(&title, 18);

        let sub = gtk4::Label::new(Some(desc.subtitle_zh));
        sub.add_css_class("nyx-nav-subtitle");
        sub.set_halign(gtk4::Align::Start);
        configure_ellipsize(&sub, 22);

        text_col.append(&title);
        text_col.append(&sub);

        item_box.append(&idx_lbl);
        item_box.append(&icon);
        item_box.append(&text_col);
        row.set_child(Some(&item_box));
        nav_list.append(&row);
    }

    left_rail.append(&nav_list);

    // Live Footer Card: Structural Archetype + Daemon Connection Status
    let footer_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    footer_card.add_css_class("nyx-rail-footer-card");

    let (_, _, init_arch_short) = archetype_labels(init_cfg.resolved.corner_profile);
    let footer_arch_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let footer_arch_key = gtk4::Label::new(Some("ARCHETYPE"));
    footer_arch_key.add_css_class("nyx-overline");
    footer_arch_key.set_halign(gtk4::Align::Start);
    footer_arch_key.set_hexpand(true);
    let footer_arch_val = gtk4::Label::new(Some(init_arch_short));
    footer_arch_val.add_css_class("nyx-badge");
    footer_arch_val.add_css_class("nyx-badge-accent");
    footer_arch_row.append(&footer_arch_key);
    footer_arch_row.append(&footer_arch_val);

    let footer_ipc_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let footer_ipc_key = gtk4::Label::new(Some("SHELL IPC"));
    footer_ipc_key.add_css_class("nyx-overline");
    footer_ipc_key.set_halign(gtk4::Align::Start);
    footer_ipc_key.set_hexpand(true);

    let ipc_init_txt = if initial.daemon_online {
        format!("ONLINE · PID {}", initial.daemon_pid.unwrap_or(0))
    } else {
        "DIRECT SYS".into()
    };
    let footer_ipc_val = gtk4::Label::new(Some(&ipc_init_txt));
    footer_ipc_val.add_css_class("nyx-badge");
    footer_ipc_val.add_css_class("nyx-tabular");
    if initial.daemon_online {
        footer_ipc_val.add_css_class("nyx-badge-ok");
    }
    footer_ipc_row.append(&footer_ipc_key);
    footer_ipc_row.append(&footer_ipc_val);

    footer_card.append(&footer_arch_row);
    footer_card.append(&footer_ipc_row);
    left_rail.append(&footer_card);

    // --- Right Content Stack (All 6 Production Domains) ---
    let stack = gtk4::Stack::builder()
        .transition_type(if init_cfg.reduced_motion {
            gtk4::StackTransitionType::None
        } else {
            gtk4::StackTransitionType::Crossfade
        })
        .transition_duration(130)
        .hexpand(true)
        .vexpand(true)
        .build();

    let page_visual = build_visual_themes_domain(runtime, initial, &coord);
    let page_display = build_display_layout_domain(runtime, initial, &coord);
    let page_audio = build_audio_streams_domain(runtime, initial, &coord);
    let page_network = build_network_bluetooth_domain(runtime, initial, &coord);
    let page_perf = build_performance_hardware_domain(runtime, initial, &coord);
    let page_keybinds = build_keybinds_config_domain(runtime, initial, &coord);

    stack.add_named(&page_visual, Some(StudioTab::VisualThemes.as_slug()));
    stack.add_named(&page_display, Some(StudioTab::DisplayLayout.as_slug()));
    stack.add_named(&page_audio, Some(StudioTab::AudioStreams.as_slug()));
    stack.add_named(&page_network, Some(StudioTab::NetworkBluetooth.as_slug()));
    stack.add_named(
        &page_perf,
        Some(StudioTab::PerformanceHardware.as_slug()),
    );
    stack.add_named(&page_keybinds, Some(StudioTab::KeybindsConfig.as_slug()));

    split_box.append(&left_rail);
    split_box.append(&stack);
    toolbar_view.set_content(Some(&split_box));
    overlay_host.set_child(Some(&toolbar_view));
    window.set_content(Some(&overlay_host));

    // Synchronize window CSS, archetype classes & footer badge whenever theme/archetype changes!
    {
        let prov = css_provider.clone();
        let win_weak = window.downgrade();
        let arch_lbl = footer_arch_val;
        let stack_weak = stack.downgrade();

        coord.on_theme_changed(move |cfg| {
            prov.load_from_string(&generate_studio_css(&cfg.resolved));
            let (_, _, short_tag) = archetype_labels(cfg.resolved.corner_profile);
            arch_lbl.set_text(short_tag);

            if let Some(win) = win_weak.upgrade() {
                for p in [
                    CornerProfile::ArchitecturalCrisp,
                    CornerProfile::SoftTactile,
                    CornerProfile::TechnicalChamfer,
                ] {
                    win.remove_css_class(archetype_css_class(p));
                }
                win.add_css_class(archetype_css_class(cfg.resolved.corner_profile));
            }
            if let Some(st) = stack_weak.upgrade() {
                st.set_transition_type(if cfg.reduced_motion {
                    gtk4::StackTransitionType::None
                } else {
                    gtk4::StackTransitionType::Crossfade
                });
            }
        });
    }

    // Tab navigation synchronizer
    let suppress_nav_signal = Rc::new(Cell::new(false));
    let switch_tab_fn: Rc<dyn Fn(StudioTab)> = {
        let st = stack.clone();
        let nl = nav_list.clone();
        let active_ref = Rc::clone(&coord.active_tab);
        let hdr_lbl = hdr_active_domain;
        let sup = Rc::clone(&suppress_nav_signal);

        Rc::new(move |tab: StudioTab| {
            *active_ref.borrow_mut() = tab;
            st.set_visible_child_name(tab.as_slug());
            if let Some(pos) = StudioTab::ALL.iter().position(|t| *t == tab) {
                let desc = &STUDIO_DOMAINS[pos];
                hdr_lbl.set_text(&format!("{}  ·  {}", desc.title_zh, desc.title_en));
                sup.set(true);
                if let Some(row) = nl.row_at_index(pos as i32) {
                    nl.select_row(Some(&row));
                }
                sup.set(false);
            }
        })
    };

    switch_tab_fn(initial_tab);

    {
        let sw = Rc::clone(&switch_tab_fn);
        let sup = Rc::clone(&suppress_nav_signal);
        nav_list.connect_row_selected(move |_, row_opt| {
            if sup.get() {
                return;
            }
            if let Some(row) = row_opt {
                let idx = row.index();
                if let Ok(u_idx) = usize::try_from(idx)
                    && let Some(&tab) = StudioTab::ALL.get(u_idx)
                {
                    sw(tab);
                }
            }
        });
    }

    // ========================================================================
    // Instant `Ctrl+K` Bilingual Command & Setting Jump Bar Overlay
    // ========================================================================
    let jump_catalog: Rc<Vec<JumpItem>> = Rc::new(build_jump_catalog(&initial.keybinds));
    let toggle_jump_fn = install_ctrl_k_jump_overlay(
        &window,
        &overlay_host,
        &jump_catalog,
        &coord,
        Rc::clone(&switch_tab_fn),
    );

    {
        let tj = Rc::clone(&toggle_jump_fn);
        hdr_jump_btn.connect_clicked(move |_| tj(None));
    }
    {
        let tj = Rc::clone(&toggle_jump_fn);
        rail_jump_btn.connect_clicked(move |_| tj(None));
    }

    // Periodic lightweight daemon connection heartbeat when running interactively
    if !runtime.read_only_mode {
        let sock = runtime.socket_path.clone();
        let rt_hb = runtime.clone();
        let ipc_lbl = footer_ipc_val;
        let win_weak = window.downgrade();

        glib::timeout_add_seconds_local(4, move || {
            let Some(win) = win_weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if !win.is_mapped() {
                return glib::ControlFlow::Continue;
            }
            let s_path = sock.clone();
            let lbl_done = ipc_lbl.clone();
            rt_hb.spawn_on_main(
                async move {
                    tokio::time::timeout(
                        Duration::from_millis(200),
                        IpcClient::send_oneshot(&s_path, DaemonRequest::Ping),
                    )
                    .await
                    .ok()
                    .and_then(Result::ok)
                },
                move |resp_opt| match resp_opt {
                    Some(DaemonResponse::Pong { pid, .. }) => {
                        lbl_done.set_text(&format!("ONLINE · PID {pid}"));
                        lbl_done.add_css_class("nyx-badge-ok");
                    }
                    _ => {
                        lbl_done.set_text("DIRECT SYS");
                        lbl_done.remove_css_class("nyx-badge-ok");
                    }
                },
            );
            glib::ControlFlow::Continue
        });
    }

    StudioShell {
        window,
        stack,
        nav_list,
        coord,
        css_provider,
        switch_tab_fn,
        toggle_jump_fn,
    }
}

fn install_ctrl_k_jump_overlay(
    window: &libadwaita::ApplicationWindow,
    overlay_host: &gtk4::Overlay,
    catalog: &Rc<Vec<JumpItem>>,
    coord: &DomainCoordinator,
    switch_tab_fn: Rc<dyn Fn(StudioTab)>,
) -> ToggleJumpFn {
    let scrim = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    scrim.add_css_class("nyx-jump-scrim");
    scrim.set_hexpand(true);
    scrim.set_vexpand(true);
    scrim.set_visible(false);

    let dialog = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    dialog.add_css_class("nyx-jump-dialog");
    dialog.set_halign(gtk4::Align::Center);
    dialog.set_valign(gtk4::Align::Start);
    dialog.set_size_request(620, -1);

    let header_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let title_lbl = gtk4::Label::new(Some("⌘ 全局指令与设置跳转 · Command & Setting Jump"));
    title_lbl.add_css_class("nyx-overline");
    title_lbl.set_halign(gtk4::Align::Start);
    title_lbl.set_hexpand(true);
    let esc_hint = gtk4::Label::new(Some("↑↓ 选择 · Enter 跳转 · Esc 关闭"));
    esc_hint.add_css_class("nyx-caption");
    header_row.append(&title_lbl);
    header_row.append(&esc_hint);

    let search_entry = gtk4::SearchEntry::builder()
        .placeholder_text("输入任意中英文关键词搜索：VRR、150%、显存、护眼、快捷键、快照、蓝牙…")
        .hexpand(true)
        .build();

    let results_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(280)
        .max_content_height(340)
        .hexpand(true)
        .build();

    let results_list = gtk4::ListBox::new();
    results_list.add_css_class("nyx-jump-list");
    results_list.set_selection_mode(gtk4::SelectionMode::Single);
    results_scroll.set_child(Some(&results_list));

    dialog.append(&header_row);
    dialog.append(&search_entry);
    dialog.append(&results_scroll);
    scrim.append(&dialog);
    overlay_host.add_overlay(&scrim);

    let current_hits: Rc<RefCell<Vec<ScoredJumpItem>>> = Rc::new(RefCell::new(Vec::new()));

    let execute_hit: Rc<dyn Fn(usize)> = {
        let hits_ref = Rc::clone(&current_hits);
        let scrim_c = scrim.clone();
        let sw_c = Rc::clone(&switch_tab_fn);
        let coord_c = coord.clone();

        Rc::new(move |idx: usize| {
            let action_opt = hits_ref.borrow().get(idx).map(|s| s.item.action.clone());
            let Some(action) = action_opt else {
                return;
            };
            scrim_c.set_visible(false);

            match action {
                JumpAction::NavigateCard { tab, card_id } => {
                    sw_c(tab);
                    coord_c.scroll_and_flash_card(card_id);
                }
                JumpAction::ApplyThemePreset { preset_id } => {
                    sw_c(StudioTab::VisualThemes);
                    if let Some(ref hook) = *coord_c.apply_preset_hook.borrow() {
                        hook(preset_id);
                    }
                    coord_c.scroll_and_flash_card("visual-presets");
                }
                JumpAction::InspectKeybind { chord } => {
                    sw_c(StudioTab::KeybindsConfig);
                    if let Some(ref hook) = *coord_c.inspect_keybind_hook.borrow() {
                        hook(&chord);
                    }
                }
            }
        })
    };

    let repopulate_jump_list: Rc<dyn Fn(&str)> = {
        let cat = Rc::clone(catalog);
        let list_w = results_list.clone();
        let hits_ref = Rc::clone(&current_hits);

        Rc::new(move |query: &str| {
            while let Some(c) = list_w.first_child() {
                list_w.remove(&c);
            }
            let ranked = search_jump_catalog(&cat, query, 14);
            for scored in &ranked {
                let row = gtk4::ListBoxRow::new();
                set_pointer(&row);
                let hbox = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);

                let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                text_col.set_hexpand(true);

                let top_lbl = gtk4::Label::new(Some(&format!(
                    "{}  ·  {}",
                    scored.item.title_zh, scored.item.title_en
                )));
                top_lbl.add_css_class("nyx-nav-title");
                top_lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&top_lbl, 52);

                let sub_lbl = gtk4::Label::new(Some(&scored.item.subtitle));
                sub_lbl.add_css_class("nyx-caption");
                sub_lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&sub_lbl, 64);

                text_col.append(&top_lbl);
                text_col.append(&sub_lbl);

                let badge = gtk4::Label::new(Some(&scored.item.badge));
                badge.add_css_class("nyx-badge");
                badge.add_css_class("nyx-badge-accent");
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
        let scrim_k = scrim.clone();
        let hits_ref = Rc::clone(&current_hits);

        key_ctrl.connect_key_pressed(move |_, keyval, _, _| {
            if keyval == gdk4::Key::Escape {
                scrim_k.set_visible(false);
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
                    }
                }
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        search_entry.add_controller(key_ctrl);
    }

    let toggle_fn: ToggleJumpFn = {
        let scrim_t = scrim.clone();
        let entry_t = search_entry;
        let repop = Rc::clone(&repopulate_jump_list);

        Rc::new(move |seed_query: Option<&str>| {
            if let Some(q) = seed_query {
                scrim_t.set_visible(true);
                entry_t.set_text(q);
                repop(q);
                let _ = entry_t.grab_focus();
                return;
            }
            let next_vis = !scrim_t.is_visible();
            scrim_t.set_visible(next_vis);
            if next_vis {
                entry_t.set_text("");
                repop("");
                let _ = entry_t.grab_focus();
            }
        })
    };

    // Global window shortcut controller (`Ctrl+K`, `Alt+1..6`, `Escape`)
    {
        let win_keys = gtk4::EventControllerKey::new();
        win_keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let tj = Rc::clone(&toggle_fn);
        let sw = switch_tab_fn;
        let scrim_w = scrim;

        win_keys.connect_key_pressed(move |_, keyval, _, state| {
            let ctrl = state.contains(gdk4::ModifierType::CONTROL_MASK);
            let alt = state.contains(gdk4::ModifierType::ALT_MASK);

            if ctrl && (keyval == gdk4::Key::k || keyval == gdk4::Key::K) {
                tj(None);
                return glib::Propagation::Stop;
            }
            if keyval == gdk4::Key::Escape && scrim_w.is_visible() {
                scrim_w.set_visible(false);
                return glib::Propagation::Stop;
            }
            if alt {
                let tab_opt = match keyval {
                    gdk4::Key::_1 => Some(StudioTab::VisualThemes),
                    gdk4::Key::_2 => Some(StudioTab::DisplayLayout),
                    gdk4::Key::_3 => Some(StudioTab::AudioStreams),
                    gdk4::Key::_4 => Some(StudioTab::NetworkBluetooth),
                    gdk4::Key::_5 => Some(StudioTab::PerformanceHardware),
                    gdk4::Key::_6 => Some(StudioTab::KeybindsConfig),
                    _ => None,
                };
                if let Some(t) = tab_opt {
                    sw(t);
                    return glib::Propagation::Stop;
                }
            }
            glib::Propagation::Proceed
        });
        window.add_controller(win_keys);
    }

    toggle_fn
}

/// Capture `window` to a pixel-exact PNG via `gtk4::WidgetPaintable` + GSK `render_texture` + `gdk4::Texture::save_to_png`.
/// Returns `Ok(None)` when GTK4 has queued a resize and the next frame paint has not completed yet.
pub fn try_capture_window_to_png(
    window: &libadwaita::ApplicationWindow,
    paintable: &gtk4::WidgetPaintable,
    output_path: &Path,
) -> Result<Option<(i32, i32)>, String> {
    let width = window.width().max(STUDIO_WINDOW_WIDTH);
    let height = window.height().max(STUDIO_WINDOW_HEIGHT);

    let snapshot = gtk4::Snapshot::new();
    paintable.snapshot(&snapshot, f64::from(width), f64::from(height));

    let Some(node) = snapshot.to_node() else {
        window.queue_draw();
        return Ok(None);
    };

    let viewport = gtk4::graphene::Rect::new(0.0, 0.0, width as f32, height as f32);

    let texture = if let Some(native_renderer) = window.renderer() {
        native_renderer.render_texture(&node, Some(&viewport))
    } else {
        let cairo_renderer = gtk4::gsk::CairoRenderer::new();
        cairo_renderer
            .realize(gdk4::Surface::NONE)
            .map_err(|e| format!("CairoRenderer realize failed: {e}"))?;
        let tex = cairo_renderer.render_texture(&node, Some(&viewport));
        cairo_renderer.unrealize();
        tex
    };

    if let Some(parent) = output_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("mkdir failed: {e}"))?;
    }
    texture
        .save_to_png(output_path)
        .map_err(|e| format!("save_to_png failed: {e}"))?;

    Ok(Some((texture.width(), texture.height())))
}

/// Run the automated `--render-screenshots <dir>` showcase pipeline, capturing every domain
/// plus the `Ctrl+K` Jump Bar to pixel-accurate PNG files and quitting cleanly.
pub fn schedule_screenshot_capture_sequence(
    app: &libadwaita::Application,
    shell: &StudioShell,
    runtime: &StudioRuntime,
    out_dir: PathBuf,
) {
    // Lock exact 1120x760 geometry & disable crossfade so every frame is crisp and floating
    shell
        .window
        .set_size_request(STUDIO_WINDOW_WIDTH, STUDIO_WINDOW_HEIGHT);
    shell.window.set_resizable(false);
    shell
        .stack
        .set_transition_type(gtk4::StackTransitionType::None);

    let paintable = gtk4::WidgetPaintable::new(Some(&shell.window));

    let steps: Vec<ScreenshotStep> = vec![
        (
            "studio-01-visual-themes.png",
            Box::new(|s, _| s.switch_tab(StudioTab::VisualThemes)),
        ),
        (
            "studio-02-display-layout.png",
            Box::new(|s, _| s.switch_tab(StudioTab::DisplayLayout)),
        ),
        (
            "studio-03-audio-streams.png",
            Box::new(|s, _| s.switch_tab(StudioTab::AudioStreams)),
        ),
        (
            "studio-04-network-bluetooth.png",
            Box::new(|s, _| s.switch_tab(StudioTab::NetworkBluetooth)),
        ),
        (
            "studio-05-performance-hardware.png",
            Box::new(|s, _| s.switch_tab(StudioTab::PerformanceHardware)),
        ),
        (
            "studio-06-keybinds-config.png",
            Box::new(|s, _| s.switch_tab(StudioTab::KeybindsConfig)),
        ),
        (
            "studio-07-ctrl-k-jump.png",
            Box::new(|s, _| {
                s.switch_tab(StudioTab::VisualThemes);
                s.open_jump_bar(Some("锐炫"));
            }),
        ),
        (
            "studio-08-archetype-chamfer.png",
            Box::new(|s, _rt| {
                // Close jump bar and demonstrate live TechnicalChamfer 44px structural transformation!
                s.open_jump_bar(None);
                s.switch_tab(StudioTab::VisualThemes);
                if let Some(ref hook) = *s.coord.apply_preset_hook.borrow() {
                    hook("cyber_neon");
                }
            }),
        ),
    ];

    let steps_rc = Rc::new(steps);
    let idx_cell = Rc::new(Cell::new(0_usize));
    let wait_ticks = Rc::new(Cell::new(0_u32));
    let ready_after_prep = Rc::new(Cell::new(false));
    let app_c = app.clone();
    let shell_c = shell.clone();
    let rt_c = runtime.clone();

    // Wait 240ms initially so async wallpaper GdkTextures & Wayland surface allocation complete cleanly
    glib::timeout_add_local_once(Duration::from_millis(240), move || {
        if let Some((_, prep)) = steps_rc.first() {
            prep(&shell_c, &rt_c);
            shell_c.window.queue_draw();
        }

        let steps_loop = Rc::clone(&steps_rc);
        let idx_loop = Rc::clone(&idx_cell);
        let wait_loop = Rc::clone(&wait_ticks);
        let ready_loop = Rc::clone(&ready_after_prep);
        let app_loop = app_c.clone();
        let shell_loop = shell_c.clone();
        let rt_loop = rt_c.clone();
        let dir_loop = out_dir.clone();
        let paintable_loop = paintable.clone();

        glib::timeout_add_local(Duration::from_millis(65), move || {
            let cur = idx_loop.get();
            let Some((filename, _)) = steps_loop.get(cur) else {
                shell_loop.window.close();
                app_loop.quit();
                return glib::ControlFlow::Break;
            };

            // Give GTK4 at least 1 frame tick after `prep` before snapshotting
            if !ready_loop.replace(true) {
                shell_loop.window.queue_draw();
                return glib::ControlFlow::Continue;
            }

            let dst = dir_loop.join(filename);
            match try_capture_window_to_png(&shell_loop.window, &paintable_loop, &dst) {
                Ok(Some((w, h))) => {
                    println!("RENDERED: {} ({w}x{h})", dst.display());
                    wait_loop.set(0);
                    ready_loop.set(false);
                }
                Ok(None) => {
                    let tries = wait_loop.get() + 1;
                    wait_loop.set(tries);
                    if tries > 30 {
                        eprintln!("ERROR timeout waiting for RenderNode on {}", dst.display());
                        std::process::exit(1);
                    }
                    return glib::ControlFlow::Continue;
                }
                Err(err) => {
                    eprintln!("ERROR rendering {}: {err}", dst.display());
                    std::process::exit(1);
                }
            }

            let next = cur + 1;
            idx_loop.set(next);
            if let Some((_, next_prep)) = steps_loop.get(next) {
                next_prep(&shell_loop, &rt_loop);
                shell_loop.window.queue_draw();
                glib::ControlFlow::Continue
            } else {
                shell_loop.window.close();
                app_loop.quit();
                glib::ControlFlow::Break
            }
        });
    });
}
