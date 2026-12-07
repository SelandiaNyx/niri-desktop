//! Domain 1 — 视觉与主题工坊 (`VisualThemes`):
//! - 3 Structural Archetype Cards with custom Cairo blueprint diagrams (`48px` Crisp / `52px` Soft / `44px` Chamfer)
//! - 6 Curated Editorial Presets × `Dark`/`Light` × `EyeCareMode` + Nyx Rail `DockEdge` (`Left`/`Right`/`Top`)
//! - Async-loaded Wallpaper Studio Grid with 1-click `DaemonRequest::WallpaperSet` & `WallpaperCycle`

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use gtk4::prelude::*;
use selandia_design::{ColorMode, CornerProfile, EyeCareMode, Rgb, all_presets};
use selandia_ipc::{DaemonRequest, DockEdge};

use crate::domains::{
    DomainCoordinator, build_domain_hero, build_section_card, configure_ellipsize,
    create_domain_scroller, set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime, WallpaperEntry};
use crate::style::archetype_labels;

pub fn build_visual_themes_domain(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
) -> gtk4::ScrolledWindow {
    let (scroller, page) = create_domain_scroller();

    let init_cfg = runtime.theme_state.borrow().clone();
    let init_contrast = init_cfg
        .resolved
        .roles
        .ink
        .contrast_ratio(init_cfg.resolved.roles.surface_card);
    let (hero, hero_badge) = build_domain_hero(
        "DOMAIN 01",
        "视觉与主题工坊",
        "VISUAL ARCHITECTURE & WALLPAPER STUDIO",
        "三维结构原型切换（非单纯换色）· WCAG AAA 7.0:1 跨应用原子同步 · 异步壁纸画廊",
        &format!(
            "{} · AAA {:.1}:1",
            init_cfg.resolved.label_zh, init_contrast
        ),
    );
    page.append(&hero);

    // ========================================================================
    // Card 1: 3 Structural Archetype Cards (`ArchitecturalCrisp`, `SoftTactile`, `TechnicalChamfer`)
    // ========================================================================
    let (arch_card, arch_actions, arch_body) = build_section_card(
        "空间结构原型",
        "STRUCTURAL ARCHETYPES",
        Some("即时切换侧脊厚度、边缘悬浮物理、圆角曲率与卡片呼吸密度，实时重塑全局布局骨架"),
    );
    coord.register_card("visual-archetypes", &scroller, &arch_card);

    let arch_readout = gtk4::Label::new(Some(&format!(
        "Rail {}px · Win {}px · Card {}px",
        init_cfg.resolved.geometry.rail_width_px,
        init_cfg.resolved.geometry.window_radius_px,
        init_cfg.resolved.geometry.card_radius_px
    )));
    arch_readout.add_css_class("nyx-badge");
    arch_actions.append(&arch_readout);

    let arch_grid = gtk4::Grid::builder()
        .column_spacing(10)
        .row_spacing(10)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    let profiles = [
        CornerProfile::ArchitecturalCrisp,
        CornerProfile::SoftTactile,
        CornerProfile::TechnicalChamfer,
    ];
    type ArchButtonItem = (CornerProfile, gtk4::Button, gtk4::DrawingArea);
    let arch_buttons: Rc<RefCell<Vec<ArchButtonItem>>> =
        Rc::new(RefCell::new(Vec::new()));

    for (idx, profile) in profiles.into_iter().enumerate() {
        let (title_bi, desc_zh, metric_tag) = archetype_labels(profile);
        let btn = gtk4::Button::new();
        btn.add_css_class("nyx-archetype-card");
        if init_cfg.resolved.corner_profile == profile {
            btn.add_css_class("selected");
        }
        set_pointer(&btn);

        let inner = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        inner.set_hexpand(true);

        // Custom Cairo Structural Diagram (`200x84`)
        let diagram = gtk4::DrawingArea::builder()
            .content_width(200)
            .content_height(84)
            .hexpand(true)
            .build();
        let rt_for_draw = runtime.clone();
        diagram.set_draw_func(move |_area, cr, width, height| {
            let cfg = rt_for_draw.theme_state.borrow();
            draw_archetype_diagram(cr, f64::from(width), f64::from(height), profile, &cfg.resolved.roles.accent, &cfg.resolved.roles.secondary, cfg.mode.is_dark());
        });

        let title_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let lbl_title = gtk4::Label::new(Some(title_bi));
        lbl_title.set_halign(gtk4::Align::Start);
        lbl_title.set_hexpand(true);
        lbl_title.add_css_class("nyx-nav-title");
        configure_ellipsize(&lbl_title, 26);

        let badge = gtk4::Label::new(Some(metric_tag));
        badge.add_css_class("nyx-badge");
        title_row.append(&lbl_title);
        title_row.append(&badge);

        let lbl_desc = gtk4::Label::new(Some(desc_zh));
        lbl_desc.add_css_class("nyx-caption");
        lbl_desc.set_halign(gtk4::Align::Start);
        lbl_desc.set_xalign(0.0);
        lbl_desc.set_wrap(true);

        inner.append(&diagram);
        inner.append(&title_row);
        inner.append(&lbl_desc);
        btn.set_child(Some(&inner));

        arch_grid.attach(&btn, idx as i32, 0, 1, 1);
        arch_buttons.borrow_mut().push((profile, btn, diagram));
    }

    arch_body.append(&arch_grid);
    page.append(&arch_card);

    // ========================================================================
    // Card 2: 6 Curated Editorial Presets × Polarity × EyeCare + Nyx Rail DockEdge
    // ========================================================================
    let (preset_card, preset_actions, preset_body) = build_section_card(
        "社论级主题矩阵与跨应用同步",
        "EDITORIAL PRESETS · EYE-CARE · DOCK EDGE",
        Some("点击同步写入 Niri theme.kdl、Alacritty、GTK 3/4、Fcitx5 矢量皮肤并通知守护进程热重载"),
    );
    coord.register_card("visual-presets", &scroller, &preset_card);

    let wcag_badge = gtk4::Label::new(Some(&format!("WCAG AAA {:.1}:1", init_contrast)));
    wcag_badge.add_css_class("nyx-badge");
    wcag_badge.add_css_class("nyx-badge-ok");
    preset_actions.append(&wcag_badge);

    // Controls Strip: Dark/Light + EyeCare + DockEdge
    let controls_wrap = gtk4::Box::new(gtk4::Orientation::Horizontal, 14);
    controls_wrap.set_hexpand(true);

    // Polarity (`Dark` / `Light`)
    let mode_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    let btn_dark = make_pill_button("深色 Dark", init_cfg.mode == ColorMode::Dark);
    let btn_light = make_pill_button("浅色 Light", init_cfg.mode == ColorMode::Light);
    mode_box.append(&btn_dark);
    mode_box.append(&btn_light);

    // Eye-Care (`Standard` / `Comfort` / `NightWarm`)
    let eye_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    let btn_eye_std = make_pill_button("标准色温", init_cfg.eye_care == EyeCareMode::Standard);
    let btn_eye_com = make_pill_button("舒适护眼", init_cfg.eye_care == EyeCareMode::Comfort);
    let btn_eye_warm = make_pill_button("夜暖柔光", init_cfg.eye_care == EyeCareMode::NightWarm);
    eye_box.append(&btn_eye_std);
    eye_box.append(&btn_eye_com);
    eye_box.append(&btn_eye_warm);

    // Nyx Rail DockEdge (`Left` / `Right` / `Top`)
    let edge_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    let edge_lbl = gtk4::Label::new(Some("侧脊停靠:"));
    edge_lbl.add_css_class("nyx-caption");
    let btn_edge_left = make_pill_button("左侧 Left", init_cfg.rail_edge == DockEdge::Left);
    let btn_edge_right = make_pill_button("右侧 Right", init_cfg.rail_edge == DockEdge::Right);
    let btn_edge_top = make_pill_button("顶栏 Top", init_cfg.rail_edge == DockEdge::Top);
    edge_box.append(&edge_lbl);
    edge_box.append(&btn_edge_left);
    edge_box.append(&btn_edge_right);
    edge_box.append(&btn_edge_top);

    controls_wrap.append(&mode_box);
    controls_wrap.append(&eye_box);
    controls_wrap.append(&edge_box);
    preset_body.append(&controls_wrap);

    // 2x3 Grid of 6 Curated Presets
    let preset_grid = gtk4::Grid::builder()
        .column_spacing(10)
        .row_spacing(10)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    type PresetButtonItem = (&'static str, gtk4::Button, gtk4::DrawingArea);
    let preset_buttons: Rc<RefCell<Vec<PresetButtonItem>>> =
        Rc::new(RefCell::new(Vec::new()));

    for (idx, preset) in all_presets().iter().enumerate() {
        let p_btn = gtk4::Button::new();
        p_btn.add_css_class("nyx-preset-card");
        if preset.id == init_cfg.preset_id {
            p_btn.add_css_class("selected");
        }
        set_pointer(&p_btn);

        let vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        vbox.set_hexpand(true);

        let top_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let p_zh = gtk4::Label::new(Some(preset.label_zh));
        p_zh.add_css_class("nyx-nav-title");
        p_zh.set_halign(gtk4::Align::Start);
        p_zh.set_hexpand(true);

        let prof_short = match preset.corner_profile {
            CornerProfile::ArchitecturalCrisp => "48px CRISP",
            CornerProfile::SoftTactile => "52px SOFT",
            CornerProfile::TechnicalChamfer => "44px HUD",
        };
        let p_tag = gtk4::Label::new(Some(prof_short));
        p_tag.add_css_class("nyx-badge");
        top_row.append(&p_zh);
        top_row.append(&p_tag);

        let p_en = gtk4::Label::new(Some(&format!(
            "{}  ·  {} / {}",
            preset.label_en, preset.typography.display_family, preset.typography.mono_family
        )));
        p_en.add_css_class("nyx-caption");
        p_en.set_halign(gtk4::Align::Start);
        configure_ellipsize(&p_en, 34);

        let swatch_bar = gtk4::DrawingArea::builder()
            .content_width(180)
            .content_height(22)
            .hexpand(true)
            .build();
        let rt_swatch = runtime.clone();
        let preset_copy = *preset;
        swatch_bar.set_draw_func(move |_area, cr, w, h| {
            let cfg = rt_swatch.theme_state.borrow();
            let resolved = preset_copy.resolve(cfg.mode, cfg.eye_care, false);
            draw_palette_strip(cr, f64::from(w), f64::from(h), &resolved);
        });

        vbox.append(&top_row);
        vbox.append(&p_en);
        vbox.append(&swatch_bar);
        p_btn.set_child(Some(&vbox));

        preset_grid.attach(&p_btn, (idx % 3) as i32, (idx / 3) as i32, 1, 1);
        preset_buttons
            .borrow_mut()
            .push((preset.id, p_btn, swatch_bar));
    }

    preset_body.append(&preset_grid);

    let sync_status_lbl = gtk4::Label::new(Some(
        "跨应用写入目标: ~/.config/niri/theme/theme.kdl · alacritty.toml · gtk-3.0/4.0 · fcitx5/themes/selandia-nyx",
    ));
    sync_status_lbl.add_css_class("nyx-caption");
    sync_status_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&sync_status_lbl, 96);
    preset_body.append(&sync_status_lbl);
    page.append(&preset_card);

    // Central theme state mutator + UI synchronizer
    let sync_visual_ui: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord = coord.clone();
        let hero_badge = hero_badge.clone();
        let arch_readout = arch_readout.clone();
        let wcag_badge = wcag_badge.clone();
        let sync_status_lbl = sync_status_lbl.clone();
        let arch_buttons = Rc::clone(&arch_buttons);
        let preset_buttons = Rc::clone(&preset_buttons);
        let btn_dark = btn_dark.clone();
        let btn_light = btn_light.clone();
        let btn_eye_std = btn_eye_std.clone();
        let btn_eye_com = btn_eye_com.clone();
        let btn_eye_warm = btn_eye_warm.clone();
        let btn_edge_left = btn_edge_left.clone();
        let btn_edge_right = btn_edge_right.clone();
        let btn_edge_top = btn_edge_top.clone();

        Rc::new(move || {
            let cfg = {
                let mut guard = rt.theme_state.borrow_mut();
                guard.recompute();
                guard.clone()
            };

            let ratio = cfg
                .resolved
                .roles
                .ink
                .contrast_ratio(cfg.resolved.roles.surface_card);
            hero_badge.set_text(&format!("{} · AAA {:.1}:1", cfg.resolved.label_zh, ratio));
            wcag_badge.set_text(&format!("WCAG AAA {:.1}:1", ratio));
            arch_readout.set_text(&format!(
                "Rail {}px · Win {}px · Card {}px",
                cfg.resolved.geometry.rail_width_px,
                cfg.resolved.geometry.window_radius_px,
                cfg.resolved.geometry.card_radius_px
            ));

            set_pill_active(&btn_dark, cfg.mode == ColorMode::Dark);
            set_pill_active(&btn_light, cfg.mode == ColorMode::Light);
            set_pill_active(&btn_eye_std, cfg.eye_care == EyeCareMode::Standard);
            set_pill_active(&btn_eye_com, cfg.eye_care == EyeCareMode::Comfort);
            set_pill_active(&btn_eye_warm, cfg.eye_care == EyeCareMode::NightWarm);
            set_pill_active(&btn_edge_left, cfg.rail_edge == DockEdge::Left);
            set_pill_active(&btn_edge_right, cfg.rail_edge == DockEdge::Right);
            set_pill_active(&btn_edge_top, cfg.rail_edge == DockEdge::Top);

            for (prof, btn, diag) in arch_buttons.borrow().iter() {
                if *prof == cfg.resolved.corner_profile {
                    btn.add_css_class("selected");
                } else {
                    btn.remove_css_class("selected");
                }
                diag.queue_draw();
            }

            for (pid, btn, swatch) in preset_buttons.borrow().iter() {
                if *pid == cfg.preset_id {
                    btn.add_css_class("selected");
                } else {
                    btn.remove_css_class("selected");
                }
                swatch.queue_draw();
            }

            sync_status_lbl.set_text(&format!(
                "已激活: {} ({}, {}) · 侧脊 {:?} ({}px) · 已通知 selandia-shell.sock 热重载",
                cfg.resolved.label_zh,
                cfg.mode.as_str(),
                cfg.eye_care.as_str(),
                cfg.rail_edge,
                cfg.resolved.geometry.rail_width_px
            ));

            coord.notify_theme_changed(&cfg);
            rt.persist_and_broadcast_theme(&cfg);
        })
    };

    // Wire Archetype buttons
    for (profile, btn, _) in arch_buttons.borrow().iter() {
        let prof = *profile;
        let rt = runtime.clone();
        let sync = Rc::clone(&sync_visual_ui);
        btn.connect_clicked(move |_| {
            rt.theme_state.borrow_mut().corner_override = Some(prof);
            sync();
        });
    }

    // Wire Preset buttons
    for (pid, btn, _) in preset_buttons.borrow().iter() {
        let preset_id = *pid;
        let rt = runtime.clone();
        let sync = Rc::clone(&sync_visual_ui);
        btn.connect_clicked(move |_| {
            {
                let mut guard = rt.theme_state.borrow_mut();
                guard.preset_id = preset_id.to_string();
                guard.corner_override = None;
            }
            sync();
        });
    }

    // Register Ctrl+K `ApplyThemePreset` hook
    {
        let rt = runtime.clone();
        let sync = Rc::clone(&sync_visual_ui);
        *coord.apply_preset_hook.borrow_mut() = Some(Box::new(move |preset_id: &str| {
            {
                let mut guard = rt.theme_state.borrow_mut();
                guard.preset_id = preset_id.to_string();
                guard.corner_override = None;
            }
            sync();
        }));
    }

    // Wire Polarity, EyeCare, and DockEdge buttons
    {
        let rt = runtime.clone();
        let sync = Rc::clone(&sync_visual_ui);
        btn_dark.connect_clicked(move |_| {
            rt.theme_state.borrow_mut().mode = ColorMode::Dark;
            sync();
        });
    }
    {
        let rt = runtime.clone();
        let sync = Rc::clone(&sync_visual_ui);
        btn_light.connect_clicked(move |_| {
            rt.theme_state.borrow_mut().mode = ColorMode::Light;
            sync();
        });
    }
    for (btn, ec) in [
        (&btn_eye_std, EyeCareMode::Standard),
        (&btn_eye_com, EyeCareMode::Comfort),
        (&btn_eye_warm, EyeCareMode::NightWarm),
    ] {
        let rt = runtime.clone();
        let sync = Rc::clone(&sync_visual_ui);
        btn.connect_clicked(move |_| {
            rt.theme_state.borrow_mut().eye_care = ec;
            sync();
        });
    }
    for (btn, edge) in [
        (&btn_edge_left, DockEdge::Left),
        (&btn_edge_right, DockEdge::Right),
        (&btn_edge_top, DockEdge::Top),
    ] {
        let rt = runtime.clone();
        let sync = Rc::clone(&sync_visual_ui);
        btn.connect_clicked(move |_| {
            rt.theme_state.borrow_mut().rail_edge = edge;
            sync();
        });
    }

    // ========================================================================
    // Card 3: Wallpaper Studio Grid (Async Thumbnails + WallpaperSet / Cycle)
    // ========================================================================
    let (wp_card, wp_actions, wp_body) = build_section_card(
        "壁纸画廊与动态轮播工坊",
        "WALLPAPER STUDIO GRID",
        Some("自动聚合迁移壁纸库、Steam Workshop 431960 缓存帧与 niri/assets，支持一键异步切换"),
    );
    coord.register_card("visual-wallpapers", &scroller, &wp_card);

    let active_wp_text = initial
        .active_wallpaper
        .as_ref()
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
        .map(|s| {
            if s.len() > 22 {
                format!("Active: {}…", &s[..18])
            } else {
                format!("Active: {s}")
            }
        })
        .unwrap_or_else(|| "Active: Default Backdrop".into());

    let wp_status_badge = gtk4::Label::new(Some(&active_wp_text));
    wp_status_badge.add_css_class("nyx-badge");
    configure_ellipsize(&wp_status_badge, 28);

    let cycle_btn = gtk4::Button::with_label("⟳ 切换下一张 (Cycle)");
    cycle_btn.add_css_class("nyx-action-primary");
    set_pointer(&cycle_btn);
    {
        let rt = runtime.clone();
        let badge = wp_status_badge.clone();
        cycle_btn.connect_clicked(move |_| {
            badge.set_text("已发送: WallpaperCycle");
            rt.send_daemon_ipc(DaemonRequest::WallpaperCycle);
        });
    }

    wp_actions.append(&wp_status_badge);
    wp_actions.append(&cycle_btn);

    // Custom wallpaper path quick setter
    let custom_wp_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let wp_entry = gtk4::Entry::builder()
        .placeholder_text("输入本地壁纸绝对路径 (.png / .webp / .jpg) 立即应用...")
        .hexpand(true)
        .build();
    wp_entry.add_css_class("nyx-omniray-entry");
    if let Some(ref act) = initial.active_wallpaper {
        wp_entry.set_text(&act.display().to_string());
    }
    let apply_path_btn = gtk4::Button::with_label("应用路径");
    apply_path_btn.add_css_class("nyx-pill-btn");
    set_pointer(&apply_path_btn);

    {
        let rt = runtime.clone();
        let entry_clone = wp_entry.clone();
        let badge = wp_status_badge.clone();
        apply_path_btn.connect_clicked(move |_| {
            let p = entry_clone.text().trim().to_string();
            if !p.is_empty() {
                badge.set_text("已应用自定义壁纸");
                rt.send_daemon_ipc(DaemonRequest::WallpaperSet { path: p });
            }
        });
    }
    custom_wp_row.append(&wp_entry);
    custom_wp_row.append(&apply_path_btn);
    wp_body.append(&custom_wp_row);

    let flow = gtk4::FlowBox::builder()
        .max_children_per_line(4)
        .min_children_per_line(3)
        .selection_mode(gtk4::SelectionMode::None)
        .column_spacing(10)
        .row_spacing(10)
        .homogeneous(true)
        .hexpand(true)
        .build();

    let tile_buttons: Rc<RefCell<Vec<(PathBuf, gtk4::Button)>>> = Rc::new(RefCell::new(Vec::new()));

    for (idx, wp) in initial.wallpapers.iter().take(12).enumerate() {
        let tile_btn = build_wallpaper_tile(
            runtime,
            wp,
            idx == 0
                || initial
                    .active_wallpaper
                    .as_ref()
                    .is_some_and(|a| a == &wp.path),
        );
        let path_clone = wp.path.clone();
        let title_clone = wp.title.clone();
        let rt = runtime.clone();
        let badge = wp_status_badge.clone();
        let entry_ref = wp_entry.clone();
        let tiles_ref = Rc::clone(&tile_buttons);

        tile_btn.connect_clicked(move |_| {
            for (p, b) in tiles_ref.borrow().iter() {
                if p == &path_clone {
                    b.add_css_class("selected");
                } else {
                    b.remove_css_class("selected");
                }
            }
            let p_str = path_clone.display().to_string();
            entry_ref.set_text(&p_str);
            badge.set_text(&format!("Active: {title_clone}"));
            rt.send_daemon_ipc(DaemonRequest::WallpaperSet { path: p_str });
        });

        flow.insert(&tile_btn, -1);
        tile_buttons.borrow_mut().push((wp.path.clone(), tile_btn));
    }

    wp_body.append(&flow);
    page.append(&wp_card);

    scroller
}

fn build_wallpaper_tile(
    runtime: &StudioRuntime,
    wp: &WallpaperEntry,
    is_selected: bool,
) -> gtk4::Button {
    let btn = gtk4::Button::new();
    btn.add_css_class("nyx-wallpaper-tile");
    if is_selected {
        btn.add_css_class("selected");
    }
    set_pointer(&btn);

    let vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 5);
    let pic = gtk4::Picture::builder()
        .content_fit(gtk4::ContentFit::Cover)
        .can_shrink(true)
        .hexpand(true)
        .build();
    pic.set_size_request(164, 92);
    pic.set_overflow(gtk4::Overflow::Hidden);

    let meta_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    let title_lbl = gtk4::Label::new(Some(&wp.title));
    title_lbl.add_css_class("nyx-caption");
    title_lbl.set_halign(gtk4::Align::Start);
    title_lbl.set_hexpand(true);
    configure_ellipsize(&title_lbl, 16);

    let tag_lbl = gtk4::Label::new(Some(&format!(
        "{} · {}K",
        wp.source_tag,
        (wp.byte_size / 1024).max(1)
    )));
    tag_lbl.add_css_class("nyx-badge");
    tag_lbl.add_css_class("nyx-tabular");

    meta_row.append(&title_lbl);
    meta_row.append(&tag_lbl);

    vbox.append(&pic);
    vbox.append(&meta_row);
    btn.set_child(Some(&vbox));

    // Async non-blocking file read -> GdkTexture decode on main thread
    let path_for_io = wp.path.clone();
    let pic_weak = pic.downgrade();
    runtime.spawn_on_main(
        async move { tokio::fs::read(&path_for_io).await.ok() },
        move |bytes_opt| {
            let Some(bytes) = bytes_opt else {
                return;
            };
            let Some(pic_strong) = pic_weak.upgrade() else {
                return;
            };
            let gbytes = glib::Bytes::from_owned(bytes);
            if let Ok(texture) = gdk4::Texture::from_bytes(&gbytes) {
                pic_strong.set_paintable(Some(&texture));
            }
        },
    );

    btn
}

fn make_pill_button(label: &str, active: bool) -> gtk4::Button {
    let b = gtk4::Button::with_label(label);
    b.add_css_class("nyx-pill-btn");
    if active {
        b.add_css_class("active");
    }
    set_pointer(&b);
    b
}

fn set_pill_active(btn: &gtk4::Button, active: bool) {
    if active {
        btn.add_css_class("active");
    } else {
        btn.remove_css_class("active");
    }
}

fn set_rgb(cr: &cairo::Context, rgb: &Rgb, alpha: f64) {
    cr.set_source_rgba(
        f64::from(rgb.r) / 255.0,
        f64::from(rgb.g) / 255.0,
        f64::from(rgb.b) / 255.0,
        alpha,
    );
}

fn draw_palette_strip(
    cr: &cairo::Context,
    width: f64,
    height: f64,
    theme: &selandia_design::ResolvedTheme,
) {
    let r = &theme.roles;
    let swatches = [
        r.surface_sunken,
        r.background,
        r.surface_high,
        r.accent,
        r.secondary,
        r.success,
    ];
    let seg_w = (width - 10.0) / (swatches.len() as f64);
    for (i, color) in swatches.iter().enumerate() {
        let x = (i as f64) * (seg_w + 2.0);
        set_rgb(cr, color, 1.0);
        cr.rectangle(x, 2.0, seg_w, (height - 4.0).max(8.0));
        let _ = cr.fill();
    }
}

/// Render a crisp architectural wireframe diagram demonstrating the structural geometry of each `CornerProfile`.
fn draw_archetype_diagram(
    cr: &cairo::Context,
    w: f64,
    h: f64,
    profile: CornerProfile,
    accent: &Rgb,
    secondary: &Rgb,
    dark: bool,
) {
    let bg = if dark {
        (0.05, 0.08, 0.11)
    } else {
        (0.92, 0.95, 0.97)
    };
    let surf = if dark {
        (0.11, 0.16, 0.21)
    } else {
        (1.0, 1.0, 1.0)
    };
    let line_alpha = if dark { 0.28 } else { 0.24 };

    // Canvas backdrop
    cr.set_source_rgba(bg.0, bg.1, bg.2, 1.0);
    cr.rectangle(0.0, 0.0, w, h);
    let _ = cr.fill();

    // Subtle drafting grid
    cr.set_source_rgba(0.5, 0.6, 0.7, 0.10);
    cr.set_line_width(1.0);
    let mut gx = 16.0;
    while gx < w {
        cr.move_to(gx, 0.0);
        cr.line_to(gx, h);
        gx += 16.0;
    }
    let _ = cr.stroke();

    match profile {
        CornerProfile::ArchitecturalCrisp => {
            // 48px Flush Docked Left Spine + sharp 4px/6px columns + 2px accent spine
            cr.set_source_rgba(surf.0, surf.1, surf.2, 0.98);
            cr.rectangle(0.0, 0.0, 26.0, h);
            let _ = cr.fill();

            set_rgb(cr, accent, 1.0);
            cr.rectangle(0.0, 18.0, 3.0, 24.0);
            let _ = cr.fill();
            cr.rectangle(25.0, 0.0, 1.0, h);
            let _ = cr.fill();

            // Two crisp 50/50 Niri scrolling columns
            let col_w = (w - 26.0 - 24.0) / 2.0;
            for idx in 0..2 {
                let cx = 34.0 + (idx as f64) * (col_w + 8.0);
                cr.set_source_rgba(surf.0, surf.1, surf.2, 0.95);
                rounded_rect(cr, cx, 8.0, col_w, h - 16.0, 4.0);
                let _ = cr.fill_preserve();
                if idx == 0 {
                    set_rgb(cr, accent, 0.9);
                    cr.set_line_width(1.5);
                } else {
                    cr.set_source_rgba(0.6, 0.7, 0.8, line_alpha);
                    cr.set_line_width(1.0);
                }
                let _ = cr.stroke();
            }
        }
        CornerProfile::SoftTactile => {
            // 52px Inset Floating Island Rail + generous rounded cards + pill indicators
            cr.set_source_rgba(surf.0, surf.1, surf.2, 0.96);
            rounded_rect(cr, 6.0, 6.0, 28.0, h - 12.0, 10.0);
            let _ = cr.fill_preserve();
            set_rgb(cr, accent, 0.65);
            cr.set_line_width(1.2);
            let _ = cr.stroke();

            // Pill workspace bubble
            set_rgb(cr, accent, 0.90);
            rounded_rect(cr, 11.0, 18.0, 18.0, 24.0, 9.0);
            let _ = cr.fill();

            let col_w = (w - 42.0 - 26.0) / 2.0;
            for idx in 0..2 {
                let cx = 44.0 + (idx as f64) * (col_w + 10.0);
                cr.set_source_rgba(surf.0, surf.1, surf.2, 0.94);
                rounded_rect(cr, cx, 10.0, col_w, h - 20.0, 11.0);
                let _ = cr.fill_preserve();
                if idx == 0 {
                    set_rgb(cr, secondary, 0.85);
                    cr.set_line_width(1.8);
                } else {
                    cr.set_source_rgba(0.6, 0.7, 0.8, line_alpha);
                    cr.set_line_width(1.0);
                }
                let _ = cr.stroke();
            }
        }
        CornerProfile::TechnicalChamfer => {
            // 44px Compact HUD Strip + 45-degree chamfered corners + 3px telemetry spine
            cr.set_source_rgba(surf.0, surf.1, surf.2, 1.0);
            cr.rectangle(0.0, 0.0, 22.0, h);
            let _ = cr.fill();

            set_rgb(cr, accent, 1.0);
            cr.rectangle(0.0, 14.0, 4.0, 28.0);
            let _ = cr.fill();
            set_rgb(cr, secondary, 0.85);
            cr.rectangle(21.0, 0.0, 1.5, h);
            let _ = cr.fill();

            let col_w = (w - 22.0 - 18.0) / 2.0;
            for idx in 0..2 {
                let cx = 28.0 + (idx as f64) * (col_w + 6.0);
                cr.set_source_rgba(surf.0, surf.1, surf.2, 0.98);
                chamfer_rect(cr, cx, 6.0, col_w, h - 12.0, 6.0);
                let _ = cr.fill_preserve();
                if idx == 0 {
                    set_rgb(cr, accent, 0.95);
                    cr.set_line_width(1.5);
                } else {
                    cr.set_source_rgba(0.6, 0.7, 0.8, line_alpha + 0.12);
                    cr.set_line_width(1.0);
                }
                let _ = cr.stroke();
            }
        }
    }
}

fn rounded_rect(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let rad = r.min(w * 0.5).min(h * 0.5);
    let deg = std::f64::consts::PI / 180.0;
    cr.new_sub_path();
    cr.arc(x + w - rad, y + rad, rad, -90.0 * deg, 0.0);
    cr.arc(x + w - rad, y + h - rad, rad, 0.0, 90.0 * deg);
    cr.arc(x + rad, y + h - rad, rad, 90.0 * deg, 180.0 * deg);
    cr.arc(x + rad, y + rad, rad, 180.0 * deg, 270.0 * deg);
    cr.close_path();
}

fn chamfer_rect(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, cut: f64) {
    let c = cut.min(w * 0.3).min(h * 0.3);
    cr.new_sub_path();
    cr.move_to(x + c, y);
    cr.line_to(x + w - c, y);
    cr.line_to(x + w, y + c);
    cr.line_to(x + w, y + h - c);
    cr.line_to(x + w - c, y + h);
    cr.line_to(x + c, y + h);
    cr.line_to(x, y + h - c);
    cr.line_to(x, y + c);
    cr.close_path();
}
