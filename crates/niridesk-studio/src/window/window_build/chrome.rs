//! Static widget chrome construction for `niridesk-studio`: flattened CSS provider,
//! `AdwApplicationWindow`, header bar, fixed `240px` grouped left rail, daemon status strip,
//! and non-homogeneous 11-page `GtkStack`.
//!
//! - **Owns**: Widget tree assembly, CSS classes, icons, tooltips, and accessible labels.
//! - **Does NOT own**: Navigation state, signal closures (`navigation`), or live rebuilds
//!   (`rebuild_ui`).
//! - **Safety & compatibility boundaries**:
//!   - Removes the display-scoped `CssProvider` on `window::destroy` to prevent leaks across
//!     repeated window creation (tests/re-opens).
//!   - Sanitizes external `initial.niri_version` via `sanitize_niri_version_input` before
//!     passing it to `format_niri_version_badge`.
//!   - Preserves exact GTK 4.12 / Libadwaita 1.5 widget hierarchy and `max_domain_min_w <= 728`.

use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::StudioTab;

use super::sanitize::sanitize_niri_version_input;
use crate::domains::{safe_icon, set_pointer};
use crate::runtime::{ActiveThemeConfig, StudioInitialData};
use crate::style::{apply_studio_style, archetype_css_class};
use crate::window::nav_history::{
    LEFT_RAIL_WIDTH, compute_adaptive_window_size, domain_descriptor, format_back_button_tooltip,
    format_ipc_status_line, format_niri_version_badge, format_window_title, hdr_mode_icon_name,
    hdr_mode_tip,
};

/// Constructed Studio window chrome widgets handed to `navigation`, `rebuild_ui`, and `wire_hooks`.
pub(super) struct StudioChrome {
    pub(super) window: libadwaita::ApplicationWindow,
    pub(super) css_provider: gtk4::CssProvider,
    pub(super) overlay_host: gtk4::Overlay,
    pub(super) toast_overlay: libadwaita::ToastOverlay,
    pub(super) header_title_box: gtk4::Box,
    pub(super) hdr_brand: gtk4::Label,
    pub(super) hdr_active_domain: gtk4::Label,
    pub(super) hdr_back_btn: gtk4::Button,
    pub(super) niri_badge: gtk4::Label,
    pub(super) hdr_mode_btn: gtk4::Button,
    pub(super) hdr_mode_icon: gtk4::Image,
    pub(super) hdr_loc_btn: gtk4::Button,
    pub(super) rail_jump_btn: gtk4::Button,
    pub(super) rj_lbl: gtk4::Label,
    pub(super) nav_list: gtk4::ListBox,
    pub(super) footer_ipc_dot: gtk4::Box,
    pub(super) footer_ipc_val: gtk4::Label,
    pub(super) stack: gtk4::Stack,
}

/// Assemble the monitor-adaptive Studio window chrome with CSS provider cleanup wired.
pub(super) fn build_studio_chrome(
    app: Option<&libadwaita::Application>,
    init_cfg: &ActiveThemeConfig,
    initial: &StudioInitialData,
    initial_tab: StudioTab,
    gallery: bool,
) -> StudioChrome {
    let init_loc = init_cfg.locale;
    let (init_w, init_h) = compute_adaptive_window_size();

    // Install Studio GTK 4.12+ flattened CssProvider at APPLICATION priority
    let css_provider = gtk4::CssProvider::new();
    apply_studio_style(&css_provider, &init_cfg.resolved);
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

    // Top HeaderBar inside AdwToolbarView
    let toolbar_view = libadwaita::ToolbarView::new();
    let header_bar = libadwaita::HeaderBar::new();
    header_bar.add_css_class("nd-studio-headerbar");

    let header_title_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let hdr_brand = gtk4::Label::new(Some(super::super::brand(gallery, init_loc)));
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

    let clean_niri_ver = initial
        .niri_version
        .as_deref()
        .map(sanitize_niri_version_input);
    let niri_badge = gtk4::Label::new(Some(&format_niri_version_badge(
        clean_niri_ver.as_deref(),
        init_loc,
    )));
    niri_badge.add_css_class("nd-badge");
    niri_badge.add_css_class("nd-tabular");
    header_bar.pack_start(&niri_badge);

    let init_mode = init_cfg.mode;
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

    StudioChrome {
        window,
        css_provider,
        overlay_host,
        toast_overlay,
        header_title_box,
        hdr_brand,
        hdr_active_domain,
        hdr_back_btn,
        niri_badge,
        hdr_mode_btn,
        hdr_mode_icon,
        hdr_loc_btn,
        rail_jump_btn,
        rj_lbl,
        nav_list,
        footer_ipc_dot,
        footer_ipc_val,
        stack,
    }
}
