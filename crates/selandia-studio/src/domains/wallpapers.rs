//! Domain 2 — Wallpapers & Dynamic Workshop (`StudioTab::Wallpapers`):
//! - Strictly hardcoded local wallpaper directory: `~/Pictures/Wallpapers` (SHA-256 deduplicated import & scan)
//! - Wired to `selandia_sys::wallpaper_engine` (`WallpaperStateFile`, Steam Workshop `431960`)
//! - Filter chips (`全部 / 本地壁纸 / 创意工坊 / 静态图片 / 视频壁纸 / 动态场景 / 仅看收藏`), rating toggles & keyword search
//! - Dynamic Scene Engine & `project.json` Properties (`--layer bottom` for interactive X-Ray, mouse, parallax, particles, FPS, bool/combo/slider/color/text)
//! - Multi-resolution display adaptation (`智能适配 / 完整显示 / 等比填充 / 拉伸铺满 / 原始居中`),
//!   per-wallpaper alignment override, horizontal/vertical focal alignment, zoom slider, and ambient blur fill
//! - Playlist rotation (`关闭 / 播完切换 / 5分钟 / 15分钟 / 30分钟 / 1小时`) & Shuffle switch
//! - Fullscreen/Maximized Auto-Pause & Audio/Gaming Smart Auto-Mute

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk4::prelude::*;
use selandia_design::tr;
use selandia_ipc::{DaemonRequest, DaemonResponse, IpcClient, UiLocale};
use selandia_sys::{
    NiriOutput, PlaylistInterval, PlaylistOrder, PlaylistTrigger, ScenePropertyKind,
    WallpaperFitMode, WallpaperItem, WallpaperKind, WallpaperLibraryFilter, WallpaperSource,
    WallpaperStateFile, deduplicate_local_wallpapers_dir, default_local_wallpapers_dir,
    describe_standalone_media_file, filter_wallpaper_items, import_file_to_local_wallpapers_dir,
    parse_scene_properties, resolve_effective_fit_mode, scan_wallpaper_library,
};

use crate::domains::{
    DomainCoordinator, build_domain_hero, build_section_card, configure_ellipsize,
    create_domain_scroller, make_pill_button, set_pill_active, set_pointer,
};
use crate::i18n_helpers::{
    format_bytes_compact, localize_wallpaper_tags, localize_wallpaper_title,
    wallpaper_aspect_label, wallpaper_kind_label, wallpaper_resolution_label,
    wallpaper_source_label,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FilterChip {
    All,
    LocalOnly,
    WorkshopOnly,
    StaticImage,
    Video,
    Scene,
    FavoritesOnly,
}

impl FilterChip {
    const ALL: [Self; 7] = [
        Self::All,
        Self::LocalOnly,
        Self::WorkshopOnly,
        Self::StaticImage,
        Self::Video,
        Self::Scene,
        Self::FavoritesOnly,
    ];

    fn label(self, locale: UiLocale) -> &'static str {
        match (self, locale) {
            (Self::All, UiLocale::ZhCn) => "全部",
            (Self::LocalOnly, UiLocale::ZhCn) => "本地壁纸",
            (Self::WorkshopOnly, UiLocale::ZhCn) => "创意工坊",
            (Self::StaticImage, UiLocale::ZhCn) => "静态图片",
            (Self::Video, UiLocale::ZhCn) => "视频壁纸",
            (Self::Scene, UiLocale::ZhCn) => "动态场景",
            (Self::FavoritesOnly, UiLocale::ZhCn) => "仅看收藏",
            (Self::All, UiLocale::EnUs) => "All",
            (Self::LocalOnly, UiLocale::EnUs) => "Local",
            (Self::WorkshopOnly, UiLocale::EnUs) => "Workshop",
            (Self::StaticImage, UiLocale::EnUs) => "Static",
            (Self::Video, UiLocale::EnUs) => "Video",
            (Self::Scene, UiLocale::EnUs) => "Scene",
            (Self::FavoritesOnly, UiLocale::EnUs) => "Favorites",
        }
    }
}

pub fn build_wallpapers_domain(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
) -> gtk4::ScrolledWindow {
    let (scroller, page) = create_domain_scroller();
    let loc = runtime.theme_state.borrow().locale;

    let total_count = initial.wallpaper_library.items.len();
    let hero_badge_txt = match loc {
        UiLocale::ZhCn => format!("壁纸库 {} 项", total_count),
        UiLocale::EnUs => format!("{} Items", total_count),
    };

    let (hero, hero_badge) = build_domain_hero(
        tr(loc, "桌面背景与动态工坊", "BACKDROP & WORKSHOP"),
        tr(loc, "壁纸与创意工坊", "Wallpapers & Workshop"),
        tr(
            loc,
            "管理高清静态壁纸、硬件解码视频壁纸与 Steam 创意工坊 (431960) 动态场景，支持智能节能暂停。",
            "Manage static backdrops, hardware-decoded video wallpapers, and Steam Workshop 431960 dynamic scenes with smart occlusion pause.",
        ),
        &hero_badge_txt,
    );
    page.append(&hero);

    let library_items: Rc<RefCell<Vec<WallpaperItem>>> =
        Rc::new(RefCell::new(initial.wallpaper_library.items.clone()));
    let wp_state: Rc<RefCell<WallpaperStateFile>> =
        Rc::new(RefCell::new(initial.wallpaper_state.clone()));
    let active_chip = Rc::new(Cell::new(FilterChip::All));
    let visible_limit = Rc::new(Cell::new(72_usize));
    let selected_key: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(
        initial
            .wallpaper_state
            .selection
            .as_ref()
            .map(|s| s.path.clone())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                initial
                    .wallpaper_library
                    .items
                    .first()
                    .map(|i| i.canonical_key.clone())
            }),
    ));

    // ========================================================================
    // Card 1: Filter Bar, Async Thumbnail Gallery & Inspector Pane
    // ========================================================================
    let (gal_card, gal_actions, gal_body) = build_section_card(
        tr(loc, "壁纸库与详情检视", "Wallpaper Gallery & Inspector"),
        Some(tr(
            loc,
            "按类型或收藏筛选壁纸，在右侧检视面板中查看分辨率、标签、收藏状态并一键应用。",
            "Filter by media type or favorites, inspect resolution and tags, and apply with one click.",
        )),
    );
    coord.register_card("wallpapers-gallery", &scroller, &gal_card);

    let backends = initial.wallpaper_library.backends;
    let backend_txt = match loc {
        UiLocale::ZhCn => format!(
            "mpvpaper：{} · linux-wallpaperengine：{}",
            if backends.mpvpaper { "就绪" } else { "预览回退" },
            if backends.linux_wallpaperengine { "就绪" } else { "预览回退" },
        ),
        UiLocale::EnUs => format!(
            "mpvpaper: {} · linux-wallpaperengine: {}",
            if backends.mpvpaper { "Ready" } else { "Preview" },
            if backends.linux_wallpaperengine { "Ready" } else { "Preview" },
        ),
    };
    let backend_badge = gtk4::Label::new(Some(&backend_txt));
    backend_badge.add_css_class("nyx-badge");
    gal_actions.append(&backend_badge);

    let cycle_btn = gtk4::Button::with_label(tr(loc, "切换下一张", "Next Wallpaper"));
    cycle_btn.add_css_class("nyx-pill-btn");
    set_pointer(&cycle_btn);
    gal_actions.append(&cycle_btn);

    // Strictly fixed local wallpaper toolbar (`~/Pictures/Wallpapers`, SHA-256 deduplicated)
    let local_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    local_bar.set_hexpand(true);

    let import_file_btn = gtk4::Button::with_label(tr(loc, "导入本地壁纸", "Import Wallpaper"));
    import_file_btn.add_css_class("nyx-pill-btn");
    import_file_btn.add_css_class("active");
    set_pointer(&import_file_btn);
    local_bar.append(&import_file_btn);

    let open_dir_btn = gtk4::Button::with_label(tr(loc, "打开目录", "Open Folder"));
    open_dir_btn.add_css_class("nyx-pill-btn");
    set_pointer(&open_dir_btn);
    local_bar.append(&open_dir_btn);

    let rescan_btn = gtk4::Button::with_label(tr(loc, "去重并扫描", "Dedupe & Scan"));
    rescan_btn.add_css_class("nyx-pill-btn");
    set_pointer(&rescan_btn);
    local_bar.append(&rescan_btn);

    let search_entry = gtk4::SearchEntry::builder()
        .placeholder_text(tr(
            loc,
            "搜索壁纸标题、标签或工坊编号…",
            "Search wallpaper title, tag, or Workshop ID...",
        ))
        .hexpand(true)
        .build();
    local_bar.append(&search_entry);
    gal_body.append(&local_bar);

    // Locked directory badge + Steam Workshop rating filter toggles
    let meta_strip = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    meta_strip.set_hexpand(true);

    let fixed_dir_lbl = gtk4::Label::new(Some(tr(loc, "本地目录（固定）：", "Local directory (fixed):")));
    fixed_dir_lbl.add_css_class("nyx-caption");
    meta_strip.append(&fixed_dir_lbl);

    let fixed_dir_full = default_local_wallpapers_dir().display().to_string();
    let fixed_dir_badge = gtk4::Label::new(Some("~/Pictures/Wallpapers"));
    fixed_dir_badge.add_css_class("nyx-badge");
    fixed_dir_badge.add_css_class("nyx-user-content");
    fixed_dir_badge.set_tooltip_text(Some(&fixed_dir_full));
    meta_strip.append(&fixed_dir_badge);

    let strip_spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    strip_spacer.set_hexpand(true);
    meta_strip.append(&strip_spacer);

    let rating_lbl = gtk4::Label::new(Some(tr(loc, "工坊分级：", "Workshop rating:")));
    rating_lbl.add_css_class("nyx-caption");
    meta_strip.append(&rating_lbl);

    let init_rf = initial.wallpaper_state.rating_filter.clone();
    let rf_everyone_btn = make_pill_button(tr(loc, "全年龄", "Everyone"), init_rf.everyone);
    let rf_question_btn = make_pill_button(tr(loc, "轻度", "Questionable"), init_rf.questionable);
    let rf_mature_btn = make_pill_button(tr(loc, "成人", "Mature"), init_rf.mature);
    meta_strip.append(&rf_everyone_btn);
    meta_strip.append(&rf_question_btn);
    meta_strip.append(&rf_mature_btn);
    gal_body.append(&meta_strip);

    // Source & media-type filter chips
    let filter_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    filter_row.set_hexpand(true);

    let chip_buttons: Rc<RefCell<Vec<(FilterChip, gtk4::Button)>>> =
        Rc::new(RefCell::new(Vec::new()));
    for chip in FilterChip::ALL {
        let btn = make_pill_button(chip.label(loc), chip == FilterChip::All);
        filter_row.append(&btn);
        chip_buttons.borrow_mut().push((chip, btn));
    }
    gal_body.append(&filter_row);

    // Split Gallery (left) + Inspector Pane (right)
    let split = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    split.set_hexpand(true);

    let gallery_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(300)
        .max_content_height(360)
        .hexpand(true)
        .build();
    gallery_scroll.add_css_class("nyx-code-scroll");

    let flow = gtk4::FlowBox::builder()
        .max_children_per_line(3)
        .min_children_per_line(2)
        .selection_mode(gtk4::SelectionMode::None)
        .column_spacing(8)
        .row_spacing(8)
        .homogeneous(true)
        .hexpand(true)
        .valign(gtk4::Align::Start)
        .margin_top(8)
        .margin_bottom(8)
        .margin_start(8)
        .margin_end(8)
        .build();
    gallery_scroll.set_child(Some(&flow));

    // Right Inspector Pane
    let inspector = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    inspector.add_css_class("nyx-subcard");
    inspector.set_size_request(264, -1);

    let insp_pic = gtk4::Picture::builder()
        .content_fit(gtk4::ContentFit::Contain)
        .can_shrink(true)
        .hexpand(true)
        .build();
    insp_pic.set_size_request(242, 136);
    insp_pic.set_overflow(gtk4::Overflow::Hidden);

    let insp_title = gtk4::Label::new(Some(tr(loc, "未选择壁纸", "No Wallpaper Selected")));
    insp_title.add_css_class("nyx-nav-title");
    insp_title.add_css_class("nyx-user-content");
    insp_title.set_halign(gtk4::Align::Start);
    configure_ellipsize(&insp_title, 26);

    let insp_badges = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let insp_kind_badge = gtk4::Label::new(Some(tr(loc, "静态图片", "Static Image")));
    insp_kind_badge.add_css_class("nyx-badge");
    insp_kind_badge.add_css_class("nyx-badge-accent");
    let insp_res_badge = gtk4::Label::new(Some("4K"));
    insp_res_badge.add_css_class("nyx-badge");
    insp_res_badge.add_css_class("nyx-tabular");
    insp_badges.append(&insp_kind_badge);
    insp_badges.append(&insp_res_badge);

    let insp_meta = gtk4::Label::new(Some(tr(loc, "来源：本地壁纸库", "Source: Local Library")));
    insp_meta.add_css_class("nyx-caption");
    insp_meta.set_halign(gtk4::Align::Start);
    insp_meta.set_wrap(true);
    insp_meta.set_xalign(0.0);

    let insp_tags = gtk4::Label::new(Some(tr(loc, "标签：无标签", "Tags: No Tags")));
    insp_tags.add_css_class("nyx-caption");
    insp_tags.set_halign(gtk4::Align::Start);
    configure_ellipsize(&insp_tags, 32);

    // Per-wallpaper fit override chips (writes cleanly to `wallpaper_properties[key].alignment`)
    let item_fit_hdr = gtk4::Label::new(Some(tr(
        loc,
        "此壁纸独立适配：",
        "Per-wallpaper fit:",
    )));
    item_fit_hdr.add_css_class("nyx-caption");
    item_fit_hdr.set_halign(gtk4::Align::Start);

    let item_fit_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .max_children_per_line(3)
        .min_children_per_line(3)
        .column_spacing(4)
        .row_spacing(4)
        .homogeneous(true)
        .build();
    let item_fit_choices: [(Option<WallpaperFitMode>, &str); 6] = [
        (None, tr(loc, "跟随全局", "Global")),
        (Some(WallpaperFitMode::Auto), tr(loc, "智能", "Auto")),
        (Some(WallpaperFitMode::Contain), tr(loc, "完整", "Fit")),
        (Some(WallpaperFitMode::Cover), tr(loc, "填充", "Fill")),
        (Some(WallpaperFitMode::Stretch), tr(loc, "拉伸", "Stretch")),
        (Some(WallpaperFitMode::Center), tr(loc, "居中", "Center")),
    ];
    type FitOverrideButtons = Rc<RefCell<Vec<(Option<WallpaperFitMode>, gtk4::Button)>>>;
    let item_fit_btns: FitOverrideButtons = Rc::new(RefCell::new(Vec::new()));
    for (mode_opt, lbl) in item_fit_choices {
        let b = make_pill_button(lbl, mode_opt.is_none());
        item_fit_flow.insert(&b, -1);
        item_fit_btns.borrow_mut().push((mode_opt, b));
    }

    let insp_fit_hint = gtk4::Label::new(None);
    insp_fit_hint.add_css_class("nyx-caption");
    insp_fit_hint.set_halign(gtk4::Align::Start);
    insp_fit_hint.set_wrap(true);
    insp_fit_hint.set_xalign(0.0);

    let insp_btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let fav_btn = gtk4::Button::with_label(tr(loc, "☆ 收藏", "☆ Favorite"));
    fav_btn.add_css_class("nyx-pill-btn");
    set_pointer(&fav_btn);

    let apply_wp_btn = gtk4::Button::with_label(tr(loc, "应用此壁纸", "Apply Wallpaper"));
    apply_wp_btn.add_css_class("nyx-action-primary");
    apply_wp_btn.set_hexpand(true);
    set_pointer(&apply_wp_btn);

    insp_btn_row.append(&fav_btn);
    insp_btn_row.append(&apply_wp_btn);

    let insp_status = gtk4::Label::new(Some(tr(
        loc,
        "点击任意缩略图可预览详情。",
        "Select any thumbnail to inspect details.",
    )));
    insp_status.add_css_class("nyx-caption");
    insp_status.set_halign(gtk4::Align::Start);
    insp_status.set_wrap(true);
    insp_status.set_xalign(0.0);

    inspector.append(&insp_pic);
    inspector.append(&insp_title);
    inspector.append(&insp_badges);
    inspector.append(&insp_meta);
    inspector.append(&insp_tags);
    inspector.append(&item_fit_hdr);
    inspector.append(&item_fit_flow);
    inspector.append(&insp_fit_hint);
    inspector.append(&insp_btn_row);
    inspector.append(&insp_status);

    let gallery_col = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    gallery_col.set_hexpand(true);
    gallery_col.append(&gallery_scroll);

    let load_more_btn = gtk4::Button::with_label(tr(loc, "加载更多壁纸", "Load More Wallpapers"));
    load_more_btn.add_css_class("nyx-pill-btn");
    load_more_btn.set_visible(false);
    set_pointer(&load_more_btn);
    gallery_col.append(&load_more_btn);

    split.append(&gallery_col);
    split.append(&inspector);
    gal_body.append(&split);
    page.append(&gal_card);

    // ========================================================================
    // Card 1B: Dynamic Scene Engine (`linux-wallpaperengine`) & X-Ray Properties
    // ========================================================================
    let (scene_card, scene_actions, scene_body) = build_section_card(
        tr(
            loc,
            "动态场景引擎与 X-Ray 属性",
            "Dynamic Scene Engine & X-Ray Properties",
        ),
        Some(tr(
            loc,
            "使用“底部交互层”以在空白桌面接收鼠标事件（启用 X-Ray 透视、眼动与视差）；修改下方属性后自动同步生效。",
            "Use the Bottom Interactive Layer to receive pointer input on exposed desktop areas (X-Ray, eye tracking, parallax); changes sync live.",
        )),
    );
    coord.register_card("wallpapers-scene", &scroller, &scene_card);

    let init_eng = initial.wallpaper_state.engine.clone();
    let init_layer_is_bottom = init_eng.sanitized_layer() == "bottom";
    let scene_layer_badge = gtk4::Label::new(Some(format_scene_layer_badge(
        init_layer_is_bottom,
        init_eng.mouse,
        loc,
    )));
    scene_layer_badge.add_css_class("nyx-badge");
    if init_layer_is_bottom && init_eng.mouse {
        scene_layer_badge.add_css_class("nyx-badge-accent");
    }
    scene_actions.append(&scene_layer_badge);

    let reset_scene_props_btn =
        gtk4::Button::with_label(tr(loc, "重置场景属性", "Reset Scene Props"));
    reset_scene_props_btn.add_css_class("nyx-pill-btn");
    reset_scene_props_btn.set_visible(false);
    set_pointer(&reset_scene_props_btn);
    scene_actions.append(&reset_scene_props_btn);

    // Layer toggle + FPS pills row
    let engine_top_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    engine_top_row.set_hexpand(true);
    let layer_lbl = gtk4::Label::new(Some(tr(loc, "渲染层级：", "Layer:")));
    layer_lbl.add_css_class("nyx-caption");
    engine_top_row.append(&layer_lbl);

    let layer_bottom_btn = make_pill_button(
        tr(loc, "底部交互层（支持 X-Ray）", "Bottom (X-Ray Input)"),
        init_layer_is_bottom,
    );
    let layer_bg_btn = make_pill_button(
        tr(loc, "背景概览层", "Background (Overview)"),
        !init_layer_is_bottom,
    );
    engine_top_row.append(&layer_bottom_btn);
    engine_top_row.append(&layer_bg_btn);

    let eng_spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    eng_spacer.set_hexpand(true);
    engine_top_row.append(&eng_spacer);

    let fps_lbl = gtk4::Label::new(Some(tr(loc, "帧率上限：", "Target FPS:")));
    fps_lbl.add_css_class("nyx-caption");
    engine_top_row.append(&fps_lbl);

    let fps_choices: [u32; 5] = [30, 60, 120, 144, 160];
    let fps_btns: Rc<RefCell<Vec<(u32, gtk4::Button)>>> = Rc::new(RefCell::new(Vec::new()));
    for fps in fps_choices {
        let b = make_pill_button(&format!("{fps} FPS"), init_eng.fps == fps);
        b.add_css_class("nyx-tabular");
        engine_top_row.append(&b);
        fps_btns.borrow_mut().push((fps, b));
    }
    scene_body.append(&engine_top_row);

    // Interactive switches: Mouse (X-Ray / eye tracking), Parallax, Particles
    let eng_switches_grid = gtk4::Grid::builder()
        .column_spacing(10)
        .row_spacing(8)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    let (mouse_card, mouse_switch) = build_toggle_subcard(
        tr(loc, "鼠标交互（X-Ray / 眼动）", "Mouse Input (X-Ray / Eye)"),
        tr(
            loc,
            "将桌面光标坐标传递给动态场景",
            "Forward pointer motion to live scenes",
        ),
        init_eng.mouse,
    );
    let (parallax_card, parallax_switch) = build_toggle_subcard(
        tr(loc, "视差效果", "Depth Parallax"),
        tr(
            loc,
            "随光标轻微平移多层景深画面",
            "Shift depth layers with cursor offset",
        ),
        init_eng.parallax,
    );
    let (particles_card, particles_switch) = build_toggle_subcard(
        tr(loc, "粒子特效", "Particle Effects"),
        tr(
            loc,
            "渲染花瓣、光点、雪花等动态粒子",
            "Render petals, glow dust, and snow particles",
        ),
        init_eng.particles,
    );
    eng_switches_grid.attach(&mouse_card, 0, 0, 1, 1);
    eng_switches_grid.attach(&parallax_card, 1, 0, 1, 1);
    eng_switches_grid.attach(&particles_card, 2, 0, 1, 1);
    scene_body.append(&eng_switches_grid);

    // Per-scene dynamic `project.json` properties container
    let scene_props_hdr_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let scene_props_hdr = gtk4::Label::new(Some(tr(
        loc,
        "当前选中场景自定义属性",
        "Selected Scene Properties",
    )));
    scene_props_hdr.add_css_class("nyx-nav-title");
    scene_props_hdr.set_halign(gtk4::Align::Start);
    scene_props_hdr_row.append(&scene_props_hdr);

    let scene_props_item_badge = gtk4::Label::new(None);
    scene_props_item_badge.add_css_class("nyx-badge");
    scene_props_item_badge.add_css_class("nyx-user-content");
    scene_props_item_badge.set_visible(false);
    scene_props_hdr_row.append(&scene_props_item_badge);
    scene_body.append(&scene_props_hdr_row);

    let scene_props_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    scene_props_box.set_hexpand(true);
    scene_body.append(&scene_props_box);

    page.append(&scene_card);

    // Debounced live scene-engine & `scene_properties` persister + IPC reload (`WallpaperReloadDisplay`)
    let scene_sync_seq = Rc::new(Cell::new(0_u64));
    let persist_scene_and_sync: Rc<dyn Fn(u64)> = {
        let rt = runtime.clone();
        let st_ref = Rc::clone(&wp_state);
        let seq_ref = Rc::clone(&scene_sync_seq);
        let layer_badge = scene_layer_badge.clone();

        Rc::new(move |debounce_ms: u64| {
            {
                let g = st_ref.borrow();
                let is_bottom = g.engine.sanitized_layer() == "bottom";
                layer_badge.set_text(format_scene_layer_badge(is_bottom, g.engine.mouse, loc));
                if is_bottom && g.engine.mouse {
                    layer_badge.add_css_class("nyx-badge-accent");
                } else {
                    layer_badge.remove_css_class("nyx-badge-accent");
                }
            }
            if rt.read_only_mode {
                return;
            }
            let seq = seq_ref.get().wrapping_add(1);
            seq_ref.set(seq);
            let dispatch = {
                let rt_c = rt.clone();
                let st_c = Rc::clone(&st_ref);
                move || {
                    let (eng, sc_props) = {
                        let g = st_c.borrow();
                        (g.engine.clone(), g.extra.get("scene_properties").cloned())
                    };
                    let ctrl = Arc::clone(&rt_c.wallpaper_ctrl);
                    let sock = rt_c.socket_path.clone();
                    rt_c.tokio_rt.spawn(async move {
                        {
                            let mut guard = ctrl.lock().await;
                            guard.state_mut().engine = eng;
                            if let Some(sp) = sc_props {
                                guard
                                    .state_mut()
                                    .extra
                                    .insert("scene_properties".to_string(), sp);
                            } else {
                                guard.state_mut().extra.remove("scene_properties");
                            }
                            let _ = guard.save_state();
                        }
                        let _ = tokio::time::timeout(
                            Duration::from_millis(900),
                            IpcClient::send_oneshot(&sock, DaemonRequest::WallpaperReloadDisplay),
                        )
                        .await;
                    });
                }
            };
            if debounce_ms == 0 {
                dispatch();
            } else {
                let seq_check = Rc::clone(&seq_ref);
                glib::timeout_add_local_once(Duration::from_millis(debounce_ms), move || {
                    if seq_check.get() == seq {
                        dispatch();
                    }
                });
            }
        })
    };

    // Wire engine layer pills, FPS pills, and interactive switches
    {
        let st_ref = Rc::clone(&wp_state);
        let b_bot = layer_bottom_btn.clone();
        let b_bg = layer_bg_btn.clone();
        let sync_fn = Rc::clone(&persist_scene_and_sync);
        layer_bottom_btn.connect_clicked(move |_| {
            set_pill_active(&b_bot, true);
            set_pill_active(&b_bg, false);
            st_ref.borrow_mut().engine.layer = "bottom".to_string();
            sync_fn(0);
        });
    }
    {
        let st_ref = Rc::clone(&wp_state);
        let b_bot = layer_bottom_btn.clone();
        let b_bg = layer_bg_btn.clone();
        let sync_fn = Rc::clone(&persist_scene_and_sync);
        layer_bg_btn.connect_clicked(move |_| {
            set_pill_active(&b_bot, false);
            set_pill_active(&b_bg, true);
            st_ref.borrow_mut().engine.layer = "background".to_string();
            sync_fn(0);
        });
    }
    for (fps, btn) in fps_btns.borrow().iter() {
        let target_fps = *fps;
        let all_f = Rc::clone(&fps_btns);
        let st_ref = Rc::clone(&wp_state);
        let sync_fn = Rc::clone(&persist_scene_and_sync);
        btn.connect_clicked(move |_| {
            for (f, b) in all_f.borrow().iter() {
                set_pill_active(b, *f == target_fps);
            }
            st_ref.borrow_mut().engine.fps = target_fps;
            sync_fn(0);
        });
    }
    {
        let st_ref = Rc::clone(&wp_state);
        let sync_fn = Rc::clone(&persist_scene_and_sync);
        mouse_switch.connect_state_set(move |_, active| {
            st_ref.borrow_mut().engine.mouse = active;
            sync_fn(0);
            glib::Propagation::Proceed
        });
    }
    {
        let st_ref = Rc::clone(&wp_state);
        let sync_fn = Rc::clone(&persist_scene_and_sync);
        parallax_switch.connect_state_set(move |_, active| {
            st_ref.borrow_mut().engine.parallax = active;
            sync_fn(0);
            glib::Propagation::Proceed
        });
    }
    {
        let st_ref = Rc::clone(&wp_state);
        let sync_fn = Rc::clone(&persist_scene_and_sync);
        particles_switch.connect_state_set(move |_, active| {
            st_ref.borrow_mut().engine.particles = active;
            sync_fn(0);
            glib::Propagation::Proceed
        });
    }

    // Track last rendered scene key so display/fit slider drags do not recreate scene widgets.
    let rendered_scene_key: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    type ScenePropsRebuilder = Rc<dyn Fn(Option<(&WallpaperItem, &str)>, bool)>;
    let rebuild_scene_props: ScenePropsRebuilder = {
        let st_ref = Rc::clone(&wp_state);
        let box_w = scene_props_box.clone();
        let item_badge = scene_props_item_badge.clone();
        let reset_btn = reset_scene_props_btn.clone();
        let cache_key = Rc::clone(&rendered_scene_key);
        let sync_fn = Rc::clone(&persist_scene_and_sync);

        Rc::new(move |selected: Option<(&WallpaperItem, &str)>, force: bool| {
            let next_key = selected.map(|(it, _)| it.canonical_key.clone());
            if !force && *cache_key.borrow() == next_key {
                return;
            }
            *cache_key.borrow_mut() = next_key;

            while let Some(child) = box_w.first_child() {
                box_w.remove(&child);
            }

            let Some((item, display_title)) = selected else {
                item_badge.set_visible(false);
                reset_btn.set_visible(false);
                let hint = gtk4::Label::new(Some(tr(
                    loc,
                    "请在上方选择一张动态场景壁纸以查看和调节属性。",
                    "Select a dynamic scene wallpaper above to inspect and adjust properties.",
                )));
                hint.add_css_class("nyx-caption");
                hint.set_halign(gtk4::Align::Start);
                box_w.append(&hint);
                return;
            };

            if !matches!(item.kind, WallpaperKind::Scene | WallpaperKind::Web) {
                item_badge.set_visible(false);
                reset_btn.set_visible(false);
                let hint = gtk4::Label::new(Some(tr(
                    loc,
                    "当前选中的是静态图片或视频壁纸；选中任意动态场景后，将在此显示 X-Ray、差分、眼动与滑块等专属属性。",
                    "Selected item is a static image or video; pick any dynamic scene to adjust X-Ray, variants, eye tracking, and sliders.",
                )));
                hint.add_css_class("nyx-caption");
                hint.set_halign(gtk4::Align::Start);
                hint.set_wrap(true);
                hint.set_xalign(0.0);
                box_w.append(&hint);
                return;
            }

            item_badge.set_text(display_title);
            item_badge.set_visible(true);
            let proj_dir = item
                .project_dir
                .as_deref()
                .unwrap_or(item.media_path.as_path());
            let defs = parse_scene_properties(proj_dir);
            if defs.is_empty() {
                reset_btn.set_visible(false);
                let hint = gtk4::Label::new(Some(tr(
                    loc,
                    "此动态场景未声明额外自定义属性（仍支持上方的底部交互层、鼠标、视差与粒子开关）。",
                    "This scene declares no extra custom properties (layer, mouse, parallax, and particle toggles above still apply).",
                )));
                hint.add_css_class("nyx-caption");
                hint.set_halign(gtk4::Align::Start);
                hint.set_wrap(true);
                hint.set_xalign(0.0);
                box_w.append(&hint);
                return;
            }

            reset_btn.set_visible(true);
            let canonical_key = item.canonical_key.clone();
            let grid = gtk4::Grid::builder()
                .column_spacing(10)
                .row_spacing(8)
                .column_homogeneous(true)
                .hexpand(true)
                .build();
            let mut row_idx: i32 = 0;
            let mut col_idx: i32 = 0;

            for def in defs {
                let saved_val = st_ref.borrow().scene_property_value(&canonical_key, &def.key);
                let is_scheme = def.key == "schemecolor";
                let label_text: String = if is_scheme {
                    tr(loc, "配色方案", "Scheme Color").to_string()
                } else {
                    def.label.clone()
                };

                let (widget, span_full) = match def.kind {
                    ScenePropertyKind::Bool { default } => {
                        let active = saved_val.as_deref().map_or(default, |s| {
                            matches!(s.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes")
                        });
                        let card = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                        card.add_css_class("nyx-subcard");
                        card.set_hexpand(true);
                        let lbl = gtk4::Label::new(Some(&label_text));
                        lbl.add_css_class("nyx-nav-title");
                        if !is_scheme {
                            lbl.add_css_class("nyx-user-content");
                        }
                        lbl.set_halign(gtk4::Align::Start);
                        lbl.set_hexpand(true);
                        configure_ellipsize(&lbl, 26);
                        lbl.set_tooltip_text(Some(&label_text));
                        let sw = gtk4::Switch::builder()
                            .active(active)
                            .valign(gtk4::Align::Center)
                            .build();
                        set_pointer(&sw);
                        let st_c = Rc::clone(&st_ref);
                        let ck = canonical_key.clone();
                        let pk = def.key.clone();
                        let sync_c = Rc::clone(&sync_fn);
                        sw.connect_state_set(move |_, is_on| {
                            st_c.borrow_mut()
                                .set_scene_property(&ck, &pk, if is_on { "1" } else { "0" });
                            sync_c(0);
                            glib::Propagation::Proceed
                        });
                        card.append(&lbl);
                        card.append(&sw);
                        (card, false)
                    }
                    ScenePropertyKind::Slider {
                        default,
                        min,
                        max,
                        step,
                        precision,
                    } => {
                        let cur = saved_val
                            .as_deref()
                            .and_then(|s| s.trim().parse::<f64>().ok())
                            .filter(|v| v.is_finite())
                            .unwrap_or(default)
                            .clamp(min, max);
                        let prec = usize::from(precision);
                        let (card, scale, val_lbl) = build_fit_slider_card(
                            &label_text,
                            min,
                            max,
                            step,
                            cur,
                            format!("{cur:.prec$}"),
                        );
                        if !is_scheme
                            && let Some(top_row) = card.first_child()
                            && let Some(lbl_w) = top_row.first_child()
                        {
                            lbl_w.add_css_class("nyx-user-content");
                        }
                        let st_c = Rc::clone(&st_ref);
                        let ck = canonical_key.clone();
                        let pk = def.key.clone();
                        let sync_c = Rc::clone(&sync_fn);
                        scale.connect_value_changed(move |sc| {
                            let v = sc.value().clamp(min, max);
                            let formatted = format_scene_slider_value(v, prec);
                            val_lbl.set_text(&formatted);
                            st_c.borrow_mut().set_scene_property(&ck, &pk, &formatted);
                            sync_c(180);
                        });
                        (card, false)
                    }
                    ScenePropertyKind::Combo { default, options } => {
                        let cur = saved_val.unwrap_or(default);
                        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
                        card.add_css_class("nyx-subcard");
                        card.set_hexpand(true);
                        let lbl = gtk4::Label::new(Some(&label_text));
                        lbl.add_css_class("nyx-nav-title");
                        if !is_scheme {
                            lbl.add_css_class("nyx-user-content");
                        }
                        lbl.set_halign(gtk4::Align::Start);
                        card.append(&lbl);

                        let flow_opts = gtk4::FlowBox::builder()
                            .selection_mode(gtk4::SelectionMode::None)
                            .column_spacing(6)
                            .row_spacing(6)
                            .max_children_per_line(8)
                            .min_children_per_line(2)
                            .hexpand(true)
                            .build();
                        let opt_btns: Rc<RefCell<Vec<(String, gtk4::Button)>>> =
                            Rc::new(RefCell::new(Vec::new()));
                        for opt in options {
                            let b = make_pill_button(&opt.label, opt.value == cur);
                            b.add_css_class("nyx-user-content");
                            b.set_tooltip_text(Some(&opt.value));
                            flow_opts.insert(&b, -1);
                            opt_btns.borrow_mut().push((opt.value, b));
                        }
                        for (val_str, btn) in opt_btns.borrow().iter() {
                            let target_val = val_str.clone();
                            let all_b = Rc::clone(&opt_btns);
                            let st_c = Rc::clone(&st_ref);
                            let ck = canonical_key.clone();
                            let pk = def.key.clone();
                            let sync_c = Rc::clone(&sync_fn);
                            btn.connect_clicked(move |_| {
                                for (v, b) in all_b.borrow().iter() {
                                    set_pill_active(b, v == &target_val);
                                }
                                st_c.borrow_mut().set_scene_property(&ck, &pk, &target_val);
                                sync_c(0);
                            });
                        }
                        card.append(&flow_opts);
                        (card, true)
                    }
                    ScenePropertyKind::Color { default } => {
                        let cur = saved_val.unwrap_or(default);
                        let card = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                        card.add_css_class("nyx-subcard");
                        card.set_hexpand(true);

                        let rgb_state = Rc::new(Cell::new(parse_lwe_rgb_tuple(&cur)));
                        let swatch = gtk4::DrawingArea::new();
                        swatch.set_content_width(18);
                        swatch.set_content_height(18);
                        swatch.set_valign(gtk4::Align::Center);
                        let rgb_draw = Rc::clone(&rgb_state);
                        swatch.set_draw_func(move |_, cr, w, h| {
                            let (r, g, b) = rgb_draw.get();
                            cr.set_source_rgb(r, g, b);
                            cr.rectangle(0.0, 0.0, f64::from(w), f64::from(h));
                            let _ = cr.fill();
                        });

                        let lbl = gtk4::Label::new(Some(&label_text));
                        lbl.add_css_class("nyx-caption");
                        if !is_scheme {
                            lbl.add_css_class("nyx-user-content");
                        }
                        lbl.set_halign(gtk4::Align::Start);
                        configure_ellipsize(&lbl, 18);

                        let entry = gtk4::Entry::builder()
                            .text(&cur)
                            .hexpand(true)
                            .max_width_chars(22)
                            .build();
                        entry.add_css_class("nyx-user-content");
                        entry.add_css_class("nyx-tabular");

                        let apply_btn = gtk4::Button::with_label(tr(loc, "应用", "Apply"));
                        apply_btn.add_css_class("nyx-pill-btn");
                        set_pointer(&apply_btn);

                        let commit_color = {
                            let entry_c = entry.clone();
                            let sw_c = swatch.clone();
                            let rgb_c = Rc::clone(&rgb_state);
                            let st_c = Rc::clone(&st_ref);
                            let ck = canonical_key.clone();
                            let pk = def.key.clone();
                            let sync_c = Rc::clone(&sync_fn);
                            Rc::new(move || {
                                let (r, g, b) = parse_lwe_rgb_tuple(&entry_c.text());
                                let norm = format!("{r:.4} {g:.4} {b:.4}");
                                rgb_c.set((r, g, b));
                                entry_c.set_text(&norm);
                                sw_c.queue_draw();
                                st_c.borrow_mut().set_scene_property(&ck, &pk, &norm);
                                sync_c(0);
                            })
                        };
                        {
                            let c = Rc::clone(&commit_color);
                            apply_btn.connect_clicked(move |_| c());
                        }
                        {
                            let c = Rc::clone(&commit_color);
                            entry.connect_activate(move |_| c());
                        }

                        card.append(&swatch);
                        card.append(&lbl);
                        card.append(&entry);
                        card.append(&apply_btn);
                        (card, false)
                    }
                    ScenePropertyKind::Text { default } => {
                        let cur = saved_val.unwrap_or(default);
                        let card = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                        card.add_css_class("nyx-subcard");
                        card.set_hexpand(true);
                        let lbl = gtk4::Label::new(Some(&label_text));
                        lbl.add_css_class("nyx-caption");
                        lbl.add_css_class("nyx-user-content");
                        configure_ellipsize(&lbl, 18);
                        let entry = gtk4::Entry::builder().text(&cur).hexpand(true).build();
                        entry.add_css_class("nyx-user-content");
                        let apply_btn = gtk4::Button::with_label(tr(loc, "应用", "Apply"));
                        apply_btn.add_css_class("nyx-pill-btn");
                        set_pointer(&apply_btn);
                        let commit_txt = {
                            let entry_c = entry.clone();
                            let st_c = Rc::clone(&st_ref);
                            let ck = canonical_key.clone();
                            let pk = def.key.clone();
                            let sync_c = Rc::clone(&sync_fn);
                            Rc::new(move || {
                                let txt = entry_c.text().to_string();
                                st_c.borrow_mut().set_scene_property(&ck, &pk, &txt);
                                sync_c(0);
                            })
                        };
                        {
                            let c = Rc::clone(&commit_txt);
                            apply_btn.connect_clicked(move |_| c());
                        }
                        {
                            let c = Rc::clone(&commit_txt);
                            entry.connect_activate(move |_| c());
                        }
                        card.append(&lbl);
                        card.append(&entry);
                        card.append(&apply_btn);
                        (card, true)
                    }
                };

                if span_full {
                    if col_idx > 0 {
                        row_idx += 1;
                        col_idx = 0;
                    }
                    grid.attach(&widget, 0, row_idx, 2, 1);
                    row_idx += 1;
                } else {
                    grid.attach(&widget, col_idx, row_idx, 1, 1);
                    col_idx += 1;
                    if col_idx >= 2 {
                        col_idx = 0;
                        row_idx += 1;
                    }
                }
            }
            box_w.append(&grid);
        })
    };

    // Wire `Reset Scene Props` button
    {
        let lib_ref = Rc::clone(&library_items);
        let st_ref = Rc::clone(&wp_state);
        let sel_ref = Rc::clone(&selected_key);
        let reb_props = Rc::clone(&rebuild_scene_props);
        let sync_fn = Rc::clone(&persist_scene_and_sync);
        reset_scene_props_btn.connect_clicked(move |_| {
            let Some(key) = sel_ref.borrow().clone() else {
                return;
            };
            st_ref.borrow_mut().reset_scene_properties(&key);
            let items = lib_ref.borrow();
            let found = items
                .iter()
                .enumerate()
                .find(|(_, it)| it.canonical_key == key || it.media_path.to_string_lossy() == key);
            if let Some((idx, it)) = found {
                let title = localize_wallpaper_title(it, idx, loc);
                reb_props(Some((it, &title)), true);
            }
            sync_fn(0);
        });
    }

    // ========================================================================
    // Card 2: Multi-Resolution Display Fit, Focal Alignment, Zoom & Ambient Blur
    // ========================================================================
    let primary_out_info = resolve_primary_output_info(&initial.niri_outputs);
    let primary_out_dims = primary_out_info.map(|(_, w, h, _)| (w, h));

    let (fit_card, fit_actions, fit_body) = build_section_card(
        tr(loc, "画面适配与分辨率调节", "Display Fit & Resolution Adaptation"),
        Some(tr(
            loc,
            "针对不同显示器分辨率与横竖屏比例自动适配壁纸，避免裁切或显示不全；所有调节实时生效。",
            "Adapt wallpapers cleanly to any display resolution or orientation without cropping; all adjustments apply live.",
        )),
    );
    coord.register_card("wallpapers-display-fit", &scroller, &fit_card);

    let out_badge_txt = match primary_out_info {
        Some((_, w, h, scale)) => match loc {
            UiLocale::ZhCn => format!("当前屏幕 {w}x{h} · {scale:.2}×"),
            UiLocale::EnUs => format!("Display {w}x{h} · {scale:.2}×"),
        },
        None => tr(loc, "自适应当前屏幕", "Adaptive Display").to_string(),
    };
    let out_res_badge = gtk4::Label::new(Some(&out_badge_txt));
    out_res_badge.add_css_class("nyx-badge");
    out_res_badge.add_css_class("nyx-tabular");
    fit_actions.append(&out_res_badge);

    let reset_fit_btn = gtk4::Button::with_label(tr(loc, "重置居中", "Reset Center"));
    reset_fit_btn.add_css_class("nyx-pill-btn");
    set_pointer(&reset_fit_btn);
    fit_actions.append(&reset_fit_btn);

    let init_disp = initial.wallpaper_state.display.clone();
    let init_mode = init_disp.fit_mode();

    let mode_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let mode_lbl = gtk4::Label::new(Some(tr(loc, "默认适配模式", "Default Fit Mode")));
    mode_lbl.add_css_class("nyx-nav-title");
    mode_lbl.set_valign(gtk4::Align::Center);
    mode_row.append(&mode_lbl);

    let global_mode_btns: Rc<RefCell<Vec<(WallpaperFitMode, gtk4::Button)>>> =
        Rc::new(RefCell::new(Vec::new()));
    for mode in WallpaperFitMode::ALL {
        let btn = make_pill_button(fit_mode_label(mode, loc), mode == init_mode);
        btn.set_tooltip_text(Some(fit_mode_tooltip(mode, loc)));
        mode_row.append(&btn);
        global_mode_btns.borrow_mut().push((mode, btn));
    }
    fit_body.append(&mode_row);

    let mode_desc_lbl = gtk4::Label::new(Some(fit_mode_tooltip(init_mode, loc)));
    mode_desc_lbl.add_css_class("nyx-caption");
    mode_desc_lbl.set_halign(gtk4::Align::Start);
    mode_desc_lbl.set_wrap(true);
    mode_desc_lbl.set_xalign(0.0);
    fit_body.append(&mode_desc_lbl);

    let sliders_grid = gtk4::Grid::builder()
        .column_spacing(12)
        .row_spacing(8)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    let (ax_card, ax_scale, ax_val_lbl) = build_fit_slider_card(
        tr(loc, "水平位置（左 / 中 / 右）", "Horizontal Position"),
        -100.0,
        100.0,
        1.0,
        (init_disp.clamped_align_x() * 100.0).round(),
        format_signed_percent((init_disp.clamped_align_x() * 100.0).round() as i32),
    );
    let (ay_card, ay_scale, ay_val_lbl) = build_fit_slider_card(
        tr(loc, "垂直位置（上 / 中 / 下）", "Vertical Position"),
        -100.0,
        100.0,
        1.0,
        (init_disp.clamped_align_y() * 100.0).round(),
        format_signed_percent((init_disp.clamped_align_y() * 100.0).round() as i32),
    );
    let (zm_card, zm_scale, zm_val_lbl) = build_fit_slider_card(
        tr(loc, "画面缩放比例", "Zoom Scale"),
        50.0,
        250.0,
        5.0,
        (init_disp.clamped_zoom() * 100.0).round(),
        format!("{}%", (init_disp.clamped_zoom() * 100.0).round() as i32),
    );

    sliders_grid.attach(&ax_card, 0, 0, 1, 1);
    sliders_grid.attach(&ay_card, 1, 0, 1, 1);
    sliders_grid.attach(&zm_card, 2, 0, 1, 1);
    fit_body.append(&sliders_grid);

    let blur_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    blur_row.add_css_class("nyx-subcard");
    let blur_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    blur_col.set_hexpand(true);
    let blur_title = gtk4::Label::new(Some(tr(
        loc,
        "留白区域模糊背景填充（静态壁纸）",
        "Blurred Ambient Fill for Letterbox Bars (Static)",
    )));
    blur_title.add_css_class("nyx-nav-title");
    blur_title.set_halign(gtk4::Align::Start);
    let blur_sub = gtk4::Label::new(Some(tr(
        loc,
        "当竖屏或非宽屏图片使用“完整显示 / 原始居中”时，用柔和 GPU 模糊延伸画面替代纯黑边。",
        "Fill exposed margins on portrait or non-16:9 images with a soft GPU-blurred backdrop instead of solid dark bars.",
    )));
    blur_sub.add_css_class("nyx-caption");
    blur_sub.set_halign(gtk4::Align::Start);
    blur_sub.set_wrap(true);
    blur_sub.set_xalign(0.0);
    blur_col.append(&blur_title);
    blur_col.append(&blur_sub);

    let blur_switch = gtk4::Switch::builder()
        .active(init_disp.blur_backdrop)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&blur_switch);
    blur_row.append(&blur_col);
    blur_row.append(&blur_switch);
    fit_body.append(&blur_row);

    page.append(&fit_card);

    // ========================================================================
    // Card 3: Playlist Scheduler, Shuffle & Smart Fullscreen Pause / Audio Mute
    // ========================================================================
    let (play_card, play_actions, play_body) = build_section_card(
        tr(
            loc,
            "壁纸轮播与智能节能策略",
            "Playlist Rotation & Smart Power/Audio Policies",
        ),
        Some(tr(
            loc,
            "配置播完切换、定时轮换周期、随机播放，以及全屏应用遮挡暂停和媒体发声自动静音。",
            "Configure switch-on-finish, timed rotation, shuffle order, fullscreen occlusion pause, and smart audio mute.",
        )),
    );
    coord.register_card("wallpapers-playlist", &scroller, &play_card);

    let init_pl = initial.wallpaper_state.playlist.clone();
    let pl_status_badge = gtk4::Label::new(Some(&format_playlist_badge(
        init_pl.enabled,
        &init_pl.trigger,
        init_pl.minutes,
        &init_pl.order,
        loc,
    )));
    pl_status_badge.add_css_class("nyx-badge");
    play_actions.append(&pl_status_badge);

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum RotationOption {
        Off,
        OnFinish,
        Interval(PlaylistInterval),
    }

    // Rotation mode pills (`Off / On Finish / 5m / 15m / 30m / 1h`) + Shuffle switch
    let timer_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let timer_lbl = gtk4::Label::new(Some(tr(loc, "自动轮播方式：", "Rotation Mode:")));
    timer_lbl.add_css_class("nyx-caption");
    timer_row.append(&timer_lbl);

    let timer_choices: [(RotationOption, &'static str, &'static str); 6] = [
        (RotationOption::Off, "关闭", "Off"),
        (RotationOption::OnFinish, "播完切换", "On Finish"),
        (RotationOption::Interval(PlaylistInterval::Min5), "5分钟", "5 min"),
        (RotationOption::Interval(PlaylistInterval::Min15), "15分钟", "15 min"),
        (RotationOption::Interval(PlaylistInterval::Min30), "30分钟", "30 min"),
        (RotationOption::Interval(PlaylistInterval::Hour1), "1小时", "1 hour"),
    ];
    let init_trigger = init_pl.trigger_mode();
    type TimerButtonList = Rc<RefCell<Vec<(RotationOption, gtk4::Button)>>>;
    let timer_btns: TimerButtonList = Rc::new(RefCell::new(Vec::new()));
    for (opt, zh_t, en_t) in timer_choices {
        let is_cur = match opt {
            RotationOption::Off => !init_pl.enabled,
            RotationOption::OnFinish => init_pl.enabled && init_trigger == PlaylistTrigger::Finished,
            RotationOption::Interval(iv) => {
                init_pl.enabled
                    && init_trigger == PlaylistTrigger::Timer
                    && init_pl.minutes == iv.minutes()
            }
        };
        let b = make_pill_button(tr(loc, zh_t, en_t), is_cur);
        timer_row.append(&b);
        timer_btns.borrow_mut().push((opt, b));
    }

    let timer_spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    timer_spacer.set_hexpand(true);

    let shuffle_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let shuffle_lbl = gtk4::Label::new(Some(tr(loc, "随机轮播顺序", "Shuffle Order")));
    shuffle_lbl.add_css_class("nyx-caption");
    let shuffle_switch = gtk4::Switch::builder()
        .active(PlaylistOrder::from_legacy(&init_pl.order) == PlaylistOrder::Shuffle)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&shuffle_switch);
    shuffle_box.append(&shuffle_lbl);
    shuffle_box.append(&shuffle_switch);

    timer_row.append(&timer_spacer);
    timer_row.append(&shuffle_box);
    play_body.append(&timer_row);

    let finish_hint_lbl = gtk4::Label::new(Some(tr(
        loc,
        "视频壁纸将在播放完毕后立即切换下一张；静态图片与动态场景按定时周期自动兜底轮换。",
        "Video wallpapers switch immediately after playback ends; static images and dynamic scenes fall back to timed rotation.",
    )));
    finish_hint_lbl.add_css_class("nyx-caption");
    finish_hint_lbl.set_halign(gtk4::Align::Start);
    finish_hint_lbl.set_wrap(true);
    finish_hint_lbl.set_xalign(0.0);
    finish_hint_lbl.set_visible(init_pl.is_finite_playback());
    play_body.append(&finish_hint_lbl);

    // Two Mandatory Smart Switches:
    // 1. 全屏或最大化时自动暂停 (`pause_fullscreen`)
    // 2. 其他应用播放音频或游戏时自动静音 (`auto_mute`)
    let smart_grid = gtk4::Grid::builder()
        .column_spacing(12)
        .row_spacing(8)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    let pause_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    pause_row.add_css_class("nyx-subcard");
    let pause_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    pause_col.set_hexpand(true);
    let pause_title = gtk4::Label::new(Some(tr(
        loc,
        "全屏或最大化时自动暂停",
        "Auto-Pause on Fullscreen or Maximized",
    )));
    pause_title.add_css_class("nyx-nav-title");
    pause_title.set_halign(gtk4::Align::Start);
    let pause_sub = gtk4::Label::new(Some(tr(
        loc,
        "当窗口遮挡显示器或进入游戏模式时冻结动态壁纸渲染，释放显卡算力。",
        "Freeze video and scene wallpaper processes when occluded or during gaming.",
    )));
    pause_sub.add_css_class("nyx-caption");
    pause_sub.set_halign(gtk4::Align::Start);
    pause_sub.set_wrap(true);
    pause_sub.set_xalign(0.0);
    pause_col.append(&pause_title);
    pause_col.append(&pause_sub);

    let pause_switch = gtk4::Switch::builder()
        .active(initial.wallpaper_state.engine.pause_fullscreen)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&pause_switch);
    pause_row.append(&pause_col);
    pause_row.append(&pause_switch);

    let mute_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    mute_row.add_css_class("nyx-subcard");
    let mute_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    mute_col.set_hexpand(true);
    let mute_title = gtk4::Label::new(Some(tr(
        loc,
        "其他应用播放音频或游戏时自动静音",
        "Auto-Mute When Other Apps Play Audio or Gaming",
    )));
    mute_title.add_css_class("nyx-nav-title");
    mute_title.set_halign(gtk4::Align::Start);
    let mute_sub = gtk4::Label::new(Some(tr(
        loc,
        "检测到音乐播放器、浏览器或游戏发声时自动将动态壁纸音轨静音。",
        "Automatically mute wallpaper audio whenever another PipeWire stream or game is active.",
    )));
    mute_sub.add_css_class("nyx-caption");
    mute_sub.set_halign(gtk4::Align::Start);
    mute_sub.set_wrap(true);
    mute_sub.set_xalign(0.0);
    mute_col.append(&mute_title);
    mute_col.append(&mute_sub);

    let mute_switch = gtk4::Switch::builder()
        .active(initial.wallpaper_state.engine.auto_mute)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&mute_switch);
    mute_row.append(&mute_col);
    mute_row.append(&mute_switch);

    smart_grid.attach(&pause_row, 0, 0, 1, 1);
    smart_grid.attach(&mute_row, 1, 0, 1, 1);
    play_body.append(&smart_grid);
    page.append(&play_card);

    // Inspector updater closure
    let update_inspector: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let lib_ref = Rc::clone(&library_items);
        let st_ref = Rc::clone(&wp_state);
        let sel_ref = Rc::clone(&selected_key);
        let item_fit_ref = Rc::clone(&item_fit_btns);
        let insp_pic = insp_pic.clone();
        let insp_title = insp_title.clone();
        let insp_kind_badge = insp_kind_badge.clone();
        let insp_res_badge = insp_res_badge.clone();
        let insp_meta = insp_meta.clone();
        let insp_tags = insp_tags.clone();
        let insp_fit_hint = insp_fit_hint.clone();
        let fav_btn = fav_btn.clone();
        let reb_scene = Rc::clone(&rebuild_scene_props);

        Rc::new(move || {
            let items = lib_ref.borrow();
            let sel = sel_ref.borrow().clone();
            let found = sel
                .as_deref()
                .and_then(|k| {
                    items
                        .iter()
                        .enumerate()
                        .find(|(_, it)| it.canonical_key == k || it.media_path.to_string_lossy() == k)
                })
                .or_else(|| items.first().map(|it| (0, it)));

            let Some((idx, item)) = found else {
                insp_title.set_text(tr(loc, "暂无匹配壁纸", "No Matching Wallpapers"));
                insp_title.set_tooltip_text(None);
                insp_fit_hint.set_text("");
                reb_scene(None, false);
                return;
            };

            let display_title = localize_wallpaper_title(item, idx, loc);
            reb_scene(Some((item, &display_title)), false);
            insp_title.set_text(&display_title);
            insp_title.set_tooltip_text(Some(&display_title));
            insp_kind_badge.set_text(wallpaper_kind_label(item.kind, loc));
            insp_res_badge.set_text(&wallpaper_resolution_label(
                item.resolution,
                item.dimensions,
                loc,
            ));

            let src_txt = wallpaper_source_label(item.source, loc);
            let asp_txt = wallpaper_aspect_label(item.aspect, loc);
            let size_txt = format_bytes_compact(item.file_size_bytes);
            insp_meta.set_text(&match loc {
                UiLocale::ZhCn => format!("来源：{src_txt} · {asp_txt} · {size_txt}"),
                UiLocale::EnUs => format!("Source: {src_txt} · {asp_txt} · {size_txt}"),
            });

            let tags_txt = localize_wallpaper_tags(&item.tags, loc);
            insp_tags.set_text(&match loc {
                UiLocale::ZhCn => format!("标签：{tags_txt}"),
                UiLocale::EnUs => format!("Tags: {tags_txt}"),
            });

            let (per_override, eff_disp) = {
                let g = st_ref.borrow();
                (
                    g.per_wallpaper_alignment(&item.canonical_key),
                    g.effective_display_for(Some(&item.canonical_key)),
                )
            };
            for (opt, btn) in item_fit_ref.borrow().iter() {
                set_pill_active(btn, *opt == per_override);
            }
            let effective =
                resolve_effective_fit_mode(eff_disp.fit_mode(), item.dimensions, primary_out_dims);
            insp_pic.set_content_fit(match effective {
                WallpaperFitMode::Cover => gtk4::ContentFit::Cover,
                WallpaperFitMode::Stretch => gtk4::ContentFit::Fill,
                WallpaperFitMode::Contain | WallpaperFitMode::Center | WallpaperFitMode::Auto => {
                    gtk4::ContentFit::Contain
                }
            });
            insp_fit_hint.set_text(match (eff_disp.fit_mode(), effective, loc) {
                (WallpaperFitMode::Auto, WallpaperFitMode::Contain, UiLocale::ZhCn) => {
                    "当前生效：智能适配 → 完整显示（防止比例差异裁切）"
                }
                (WallpaperFitMode::Auto, WallpaperFitMode::Cover, UiLocale::ZhCn) => {
                    "当前生效：智能适配 → 等比填充（比例匹配）"
                }
                (WallpaperFitMode::Auto, WallpaperFitMode::Contain, UiLocale::EnUs) => {
                    "Active: Auto → Fit Complete (prevents cropping)"
                }
                (WallpaperFitMode::Auto, WallpaperFitMode::Cover, UiLocale::EnUs) => {
                    "Active: Auto → Proportional Fill (aspect matched)"
                }
                (_, m, UiLocale::ZhCn) => match m {
                    WallpaperFitMode::Cover => "当前生效：等比填充（可调下方位置滑块防切头）",
                    WallpaperFitMode::Contain => "当前生效：完整显示（零裁切）",
                    WallpaperFitMode::Stretch => "当前生效：拉伸铺满",
                    WallpaperFitMode::Center => "当前生效：原始居中（大图自动缩小）",
                    WallpaperFitMode::Auto => "当前生效：智能适配",
                },
                (_, m, UiLocale::EnUs) => match m {
                    WallpaperFitMode::Cover => "Active: Fill (use alignment sliders to frame)",
                    WallpaperFitMode::Contain => "Active: Fit Complete (zero crop)",
                    WallpaperFitMode::Stretch => "Active: Stretch to Display",
                    WallpaperFitMode::Center => "Active: Native Center",
                    WallpaperFitMode::Auto => "Active: Smart Auto",
                },
            });

            fav_btn.set_label(if item.favorite {
                tr(loc, "★ 已收藏", "★ Favorited")
            } else {
                tr(loc, "☆ 收藏", "☆ Favorite")
            });
            set_pill_active(&fav_btn, item.favorite);

            if let Some(preview) = item.effective_preview_image().map(PathBuf::from) {
                load_picture_async(&rt, &insp_pic, preview);
            }
        })
    };

    // Gallery rebuilder closure
    let rebuild_gallery: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let lib_ref = Rc::clone(&library_items);
        let st_ref = Rc::clone(&wp_state);
        let chip_ref = Rc::clone(&active_chip);
        let limit_ref = Rc::clone(&visible_limit);
        let sel_ref = Rc::clone(&selected_key);
        let search_w = search_entry.clone();
        let flow_w = flow.clone();
        let more_btn = load_more_btn.clone();
        let hero_b = hero_badge.clone();
        let upd_insp = Rc::clone(&update_inspector);

        Rc::new(move || {
            while let Some(child) = flow_w.first_child() {
                flow_w.remove(&child);
            }

            let chip = chip_ref.get();
            let filter = WallpaperLibraryFilter {
                kind: match chip {
                    FilterChip::All
                    | FilterChip::LocalOnly
                    | FilterChip::WorkshopOnly
                    | FilterChip::Scene
                    | FilterChip::FavoritesOnly => None,
                    FilterChip::StaticImage => Some(WallpaperKind::Image),
                    FilterChip::Video => Some(WallpaperKind::Video),
                },
                source: match chip {
                    FilterChip::LocalOnly => Some(WallpaperSource::Local),
                    FilterChip::WorkshopOnly => Some(WallpaperSource::SteamWorkshop),
                    _ => None,
                },
                aspect: None,
                favorites_only: chip == FilterChip::FavoritesOnly,
                query: search_w.text().to_string(),
            };

            let items_guard = lib_ref.borrow();
            let st_guard = st_ref.borrow();
            let local_total = items_guard
                .iter()
                .filter(|i| i.source == WallpaperSource::Local)
                .count();
            let mut filtered =
                filter_wallpaper_items(&items_guard, &filter, &st_guard.rating_filter);
            if chip == FilterChip::Scene {
                filtered.retain(|i| matches!(i.kind, WallpaperKind::Scene | WallpaperKind::Web));
            }
            if chip == FilterChip::All {
                // Keep favorited items first, then surface user local wallpapers before long Workshop lists
                filtered.sort_by(|a, b| {
                    b.favorite
                        .cmp(&a.favorite)
                        .then_with(|| {
                            (b.source == WallpaperSource::Local)
                                .cmp(&(a.source == WallpaperSource::Local))
                        })
                        .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
                });
            }

            hero_b.set_text(&match loc {
                UiLocale::ZhCn => format!(
                    "显示 {} / {} 项（本地 {}）",
                    filtered.len(),
                    items_guard.len(),
                    local_total
                ),
                UiLocale::EnUs => format!(
                    "{} / {} Items ({} Local)",
                    filtered.len(),
                    items_guard.len(),
                    local_total
                ),
            });

            let cur_sel = sel_ref.borrow().clone();
            let tile_btns: Rc<RefCell<Vec<(String, gtk4::Button)>>> =
                Rc::new(RefCell::new(Vec::new()));

            let total_matched = filtered.len();
            let cur_limit = limit_ref.get().max(72);
            let shown_count = total_matched.min(cur_limit);
            if total_matched > shown_count {
                let remaining = total_matched - shown_count;
                more_btn.set_label(&match loc {
                    UiLocale::ZhCn => {
                        format!("加载更多（已显示 {shown_count} / {total_matched}，剩余 {remaining} 项）")
                    }
                    UiLocale::EnUs => {
                        format!("Load More ({shown_count} / {total_matched} shown, {remaining} remaining)")
                    }
                });
                more_btn.set_visible(true);
            } else {
                more_btn.set_visible(false);
            }

            for (idx, item) in filtered.into_iter().take(cur_limit).enumerate() {
                let is_sel = cur_sel
                    .as_deref()
                    .is_some_and(|k| k == item.canonical_key || k == item.media_path.to_string_lossy())
                    || (cur_sel.is_none() && idx == 0);
                let tile = build_gallery_tile(&rt, item, idx, is_sel, loc);
                let key = item.canonical_key.clone();
                let sel_c = Rc::clone(&sel_ref);
                let tiles_c = Rc::clone(&tile_btns);
                let upd_c = Rc::clone(&upd_insp);

                tile.connect_clicked(move |_| {
                    *sel_c.borrow_mut() = Some(key.clone());
                    for (k, b) in tiles_c.borrow().iter() {
                        if k == &key {
                            b.add_css_class("selected");
                        } else {
                            b.remove_css_class("selected");
                        }
                    }
                    upd_c();
                });

                flow_w.insert(&tile, -1);
                tile_btns.borrow_mut().push((item.canonical_key.clone(), tile));
            }

            drop(st_guard);
            drop(items_guard);
            upd_insp();
        })
    };

    rebuild_gallery();

    // Shared async library rescan + SHA-256 local deduplication helper
    let trigger_rescan: Rc<dyn Fn(Option<String>, bool)> = {
        let rt = runtime.clone();
        let lib_ref = Rc::clone(&library_items);
        let st_ref = Rc::clone(&wp_state);
        let sel_ref = Rc::clone(&selected_key);
        let reb = Rc::clone(&rebuild_gallery);
        let status_lbl = insp_status.clone();
        Rc::new(move |select_after: Option<String>, dedupe_disk: bool| {
            let snap = st_ref.borrow().clone();
            let ro = rt.read_only_mode;
            let lib_c = Rc::clone(&lib_ref);
            let sel_c = Rc::clone(&sel_ref);
            let reb_c = Rc::clone(&reb);
            let status_c = status_lbl.clone();
            status_lbl.set_text(tr(loc, "正在扫描壁纸目录…", "Scanning wallpaper library..."));
            rt.spawn_on_main(
                async move {
                    tokio::task::spawn_blocking(move || {
                        let removed = if dedupe_disk && !ro {
                            deduplicate_local_wallpapers_dir(&default_local_wallpapers_dir())
                                .unwrap_or(0)
                        } else {
                            0
                        };
                        (scan_wallpaper_library(&snap, &[]), removed)
                    })
                    .await
                    .ok()
                },
                move |res| {
                    if let Some((scanned, removed)) = res {
                        let local_n = scanned
                            .items
                            .iter()
                            .filter(|i| i.source == WallpaperSource::Local)
                            .count();
                        let total_n = scanned.items.len();
                        *lib_c.borrow_mut() = scanned.items;
                        if let Some(k) = select_after {
                            *sel_c.borrow_mut() = Some(k);
                        }
                        reb_c();
                        status_c.set_text(&match (loc, removed) {
                            (UiLocale::ZhCn, 0) => {
                                format!("扫描完成：共 {total_n} 项（本地 {local_n} 项，无重复）。")
                            }
                            (UiLocale::ZhCn, n) => {
                                format!("扫描完成：共 {total_n} 项（本地 {local_n} 项，已去重 {n} 个重复文件）。")
                            }
                            (UiLocale::EnUs, 0) => {
                                format!("Scan complete: {total_n} items ({local_n} local, no duplicates).")
                            }
                            (UiLocale::EnUs, n) => {
                                format!("Scan complete: {total_n} items ({local_n} local, removed {n} duplicates).")
                            }
                        });
                    }
                },
            );
        })
    };

    // Wire Workshop age-rating filter toggles (Everyone / Questionable / Mature)
    let persist_rating_filter: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let st_ref = Rc::clone(&wp_state);
        let limit_ref = Rc::clone(&visible_limit);
        let reb = Rc::clone(&rebuild_gallery);
        Rc::new(move || {
            limit_ref.set(72);
            reb();
            if rt.read_only_mode {
                return;
            }
            let rf = st_ref.borrow().rating_filter.clone();
            let ctrl = Arc::clone(&rt.wallpaper_ctrl);
            rt.tokio_rt.spawn(async move {
                let mut g = ctrl.lock().await;
                g.state_mut().rating_filter = rf;
                let _ = g.save_state();
            });
        })
    };
    {
        let st_ref = Rc::clone(&wp_state);
        let btn = rf_everyone_btn.clone();
        let save_rf = Rc::clone(&persist_rating_filter);
        rf_everyone_btn.connect_clicked(move |_| {
            let next = {
                let mut g = st_ref.borrow_mut();
                g.rating_filter.everyone = !g.rating_filter.everyone;
                g.rating_filter.everyone
            };
            set_pill_active(&btn, next);
            save_rf();
        });
    }
    {
        let st_ref = Rc::clone(&wp_state);
        let btn = rf_question_btn.clone();
        let save_rf = Rc::clone(&persist_rating_filter);
        rf_question_btn.connect_clicked(move |_| {
            let next = {
                let mut g = st_ref.borrow_mut();
                g.rating_filter.questionable = !g.rating_filter.questionable;
                g.rating_filter.questionable
            };
            set_pill_active(&btn, next);
            save_rf();
        });
    }
    {
        let st_ref = Rc::clone(&wp_state);
        let btn = rf_mature_btn.clone();
        let save_rf = Rc::clone(&persist_rating_filter);
        rf_mature_btn.connect_clicked(move |_| {
            let next = {
                let mut g = st_ref.borrow_mut();
                g.rating_filter.mature = !g.rating_filter.mature;
                g.rating_filter.mature
            };
            set_pill_active(&btn, next);
            save_rf();
        });
    }

    // Wire `Import Local Wallpaper` -> copies into strictly fixed `~/Pictures/Wallpapers` with SHA-256 dedup
    {
        let rt = runtime.clone();
        let lib_ref = Rc::clone(&library_items);
        let st_ref = Rc::clone(&wp_state);
        let sel_ref = Rc::clone(&selected_key);
        let chip_ref = Rc::clone(&active_chip);
        let all_c = Rc::clone(&chip_buttons);
        let reb = Rc::clone(&rebuild_gallery);
        let status_lbl = insp_status.clone();

        import_file_btn.connect_clicked(move |btn| {
            let filter = gtk4::FileFilter::new();
            filter.set_name(Some(tr(
                loc,
                "图片与视频壁纸",
                "Image & Video Wallpapers",
            )));
            for pat in [
                "*.png", "*.PNG", "*.jpg", "*.JPG", "*.jpeg", "*.JPEG", "*.webp", "*.WEBP",
                "*.bmp", "*.BMP", "*.svg", "*.SVG", "*.gif", "*.GIF", "*.mp4", "*.MP4",
                "*.webm", "*.WEBM", "*.mkv", "*.MKV", "*.mov", "*.MOV", "*.m4v", "*.avi",
            ] {
                filter.add_pattern(pat);
            }
            let filters = gio::ListStore::new::<gtk4::FileFilter>();
            filters.append(&filter);

            let dialog = gtk4::FileDialog::builder()
                .title(tr(
                    loc,
                    "导入壁纸至本地壁纸目录",
                    "Import Wallpaper to Local Folder",
                ))
                .modal(true)
                .filters(&filters)
                .default_filter(&filter)
                .build();
            let parent_win = btn.root().and_then(|r| r.downcast::<gtk4::Window>().ok());

            let rt_c = rt.clone();
            let lib_c = Rc::clone(&lib_ref);
            let st_c = Rc::clone(&st_ref);
            let sel_c = Rc::clone(&sel_ref);
            let chip_c = Rc::clone(&chip_ref);
            let all_chips = Rc::clone(&all_c);
            let reb_c = Rc::clone(&reb);
            let status_c = status_lbl.clone();

            dialog.open(parent_win.as_ref(), gio::Cancellable::NONE, move |res| {
                let Ok(file) = res else {
                    return;
                };
                let Some(src_path) = file.path() else {
                    return;
                };
                if rt_c.read_only_mode {
                    status_c.set_text(tr(
                        loc,
                        "预览模式：已跳过文件导入。",
                        "Preview mode: skipped file import.",
                    ));
                    return;
                }
                status_c.set_text(tr(
                    loc,
                    "正在校验哈希并导入本地壁纸…",
                    "Hashing and importing local wallpaper...",
                ));
                let rt_bg = rt_c.clone();
                let st_snap = st_c.borrow().clone();
                let lib_done = Rc::clone(&lib_c);
                let st_done = Rc::clone(&st_c);
                let sel_done = Rc::clone(&sel_c);
                let chip_done = Rc::clone(&chip_c);
                let chips_done = Rc::clone(&all_chips);
                let reb_done = Rc::clone(&reb_c);
                let status_done = status_c.clone();
                let sock = rt_c.socket_path.clone();
                let ctrl = Arc::clone(&rt_c.wallpaper_ctrl);

                rt_bg.spawn_on_main(
                    async move {
                        let imported = tokio::task::spawn_blocking(move || {
                            let (dest_path, newly_copied) =
                                import_file_to_local_wallpapers_dir(&src_path)?;
                            let item = describe_standalone_media_file(&dest_path, &st_snap);
                            Ok::<_, selandia_sys::WallpaperError>((dest_path, newly_copied, item))
                        })
                        .await
                        .ok()?;
                        let Ok((dest_path, newly_copied, Some(item))) = imported else {
                            return None;
                        };
                        let fixed_root = default_local_wallpapers_dir().display().to_string();
                        {
                            let mut g = ctrl.lock().await;
                            g.state_mut().roots = vec![fixed_root];
                            let _ = g.save_state();
                        }
                        let ipc_resp = tokio::time::timeout(
                            std::time::Duration::from_millis(1200),
                            IpcClient::send_oneshot(
                                &sock,
                                DaemonRequest::WallpaperSet {
                                    path: dest_path.to_string_lossy().into_owned(),
                                },
                            ),
                        )
                        .await
                        .ok()
                        .and_then(Result::ok);
                        Some((item, newly_copied, ipc_resp))
                    },
                    move |outcome| {
                        let Some((item, newly_copied, resp)) = outcome else {
                            status_done.set_text(tr(
                                loc,
                                "导入失败：不支持的文件格式或无法读取源文件。",
                                "Import failed: unsupported format or unreadable source file.",
                            ));
                            return;
                        };
                        let key = item.canonical_key.clone();
                        st_done.borrow_mut().roots =
                            vec![default_local_wallpapers_dir().display().to_string()];
                        {
                            let mut list = lib_done.borrow_mut();
                            if !list.iter().any(|it| it.canonical_key == key) {
                                list.insert(0, item);
                            }
                        }
                        *sel_done.borrow_mut() = Some(key);
                        chip_done.set(FilterChip::LocalOnly);
                        for (c, b) in chips_done.borrow().iter() {
                            set_pill_active(b, *c == FilterChip::LocalOnly);
                        }
                        reb_done();
                        status_done.set_text(match (newly_copied, resp, loc) {
                            (true, Some(DaemonResponse::Ack { .. }), UiLocale::ZhCn) => {
                                "已导入本地壁纸目录并立即应用。"
                            }
                            (false, Some(DaemonResponse::Ack { .. }), UiLocale::ZhCn) => {
                                "检测到内容完全相同的壁纸，已自动去重并应用已有文件。"
                            }
                            (true, _, UiLocale::ZhCn) => {
                                "已导入本地壁纸目录（未连接到桌面守护进程）。"
                            }
                            (false, _, UiLocale::ZhCn) => {
                                "检测到相同壁纸，已自动去重并选中已有文件。"
                            }
                            (true, Some(DaemonResponse::Ack { .. }), UiLocale::EnUs) => {
                                "Imported into local wallpaper directory and applied."
                            }
                            (false, Some(DaemonResponse::Ack { .. }), UiLocale::EnUs) => {
                                "Identical file already exists; deduplicated and applied existing wallpaper."
                            }
                            (true, _, UiLocale::EnUs) => {
                                "Imported into local wallpaper directory; shell daemon unreachable."
                            }
                            (false, _, UiLocale::EnUs) => {
                                "Identical file already exists; deduplicated and selected existing wallpaper."
                            }
                        });
                    },
                );
            });
        });
    }

    // Wire `Open Folder` -> detached `xdg-open ~/Pictures/Wallpapers`
    {
        let ro = runtime.read_only_mode;
        let status_lbl = insp_status.clone();
        open_dir_btn.connect_clicked(move |_| {
            let dir = default_local_wallpapers_dir();
            if ro {
                status_lbl.set_text(tr(
                    loc,
                    "预览模式：已跳过打开文件管理器。",
                    "Preview mode: skipped opening file manager.",
                ));
                return;
            }
            let _ = std::fs::create_dir_all(&dir);
            match std::process::Command::new("xdg-open")
                .arg(&dir)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
            {
                Ok(mut child) => {
                    std::thread::spawn(move || {
                        let _ = child.wait();
                    });
                }
                Err(_) => {
                    status_lbl.set_text(tr(
                        loc,
                        "无法启动文件管理器打开本地壁纸目录。",
                        "Could not launch file manager for local wallpaper folder.",
                    ));
                }
            }
        });
    }

    // Wire `Dedupe & Scan`
    {
        let rescan_fn = Rc::clone(&trigger_rescan);
        rescan_btn.connect_clicked(move |_| rescan_fn(None, true));
    }

    // Wire Load More pagination button
    {
        let limit_ref = Rc::clone(&visible_limit);
        let reb = Rc::clone(&rebuild_gallery);
        load_more_btn.connect_clicked(move |_| {
            limit_ref.set(limit_ref.get().saturating_add(72));
            reb();
        });
    }

    // Wire filter chips & search
    for (chip, btn) in chip_buttons.borrow().iter() {
        let target = *chip;
        let chip_ref = Rc::clone(&active_chip);
        let limit_ref = Rc::clone(&visible_limit);
        let all_c = Rc::clone(&chip_buttons);
        let reb = Rc::clone(&rebuild_gallery);
        btn.connect_clicked(move |_| {
            chip_ref.set(target);
            limit_ref.set(72);
            for (c, b) in all_c.borrow().iter() {
                set_pill_active(b, *c == target);
            }
            reb();
        });
    }
    {
        let limit_ref = Rc::clone(&visible_limit);
        let reb = Rc::clone(&rebuild_gallery);
        search_entry.connect_search_changed(move |_| {
            limit_ref.set(72);
            reb();
        });
    }

    // Wire Favorite Toggle
    {
        let rt = runtime.clone();
        let lib_ref = Rc::clone(&library_items);
        let st_ref = Rc::clone(&wp_state);
        let sel_ref = Rc::clone(&selected_key);
        let reb = Rc::clone(&rebuild_gallery);

        fav_btn.connect_clicked(move |_| {
            let Some(key) = sel_ref.borrow().clone() else {
                return;
            };
            let now_fav = st_ref.borrow_mut().toggle_favorite(&key);
            if let Some(it) = lib_ref
                .borrow_mut()
                .iter_mut()
                .find(|i| i.canonical_key == key)
            {
                it.favorite = now_fav;
            }
            if !rt.read_only_mode {
                let snapshot = st_ref.borrow().clone();
                let ctrl = Arc::clone(&rt.wallpaper_ctrl);
                rt.tokio_rt.spawn(async move {
                    let mut guard = ctrl.lock().await;
                    guard.state_mut().favorites = snapshot.favorites.clone();
                    let _ = guard.save_state();
                });
            }
            reb();
        });
    }

    // Wire Apply Wallpaper button (single authoritative `selandia-shell` daemon owns mpvpaper/LWE)
    {
        let rt = runtime.clone();
        let lib_ref = Rc::clone(&library_items);
        let sel_ref = Rc::clone(&selected_key);
        let status_lbl = insp_status.clone();

        apply_wp_btn.connect_clicked(move |_| {
            let item_opt = {
                let items = lib_ref.borrow();
                let sel = sel_ref.borrow().clone();
                sel.as_deref()
                    .and_then(|k| {
                        items
                            .iter()
                            .find(|i| i.canonical_key == k || i.media_path.to_string_lossy() == k)
                    })
                    .or_else(|| items.first())
                    .cloned()
            };
            let Some(item) = item_opt else {
                return;
            };
            if rt.read_only_mode {
                status_lbl.set_text(tr(
                    loc,
                    "预览模式：已验证壁纸参数。",
                    "Preview mode: parameters verified.",
                ));
                return;
            }

            let ipc_path = item.canonical_key.clone();
            let kind = item.kind;
            let sock = rt.socket_path.clone();
            let ctrl = Arc::clone(&rt.wallpaper_ctrl);
            let status_done = status_lbl.clone();
            let preview_fallback = item
                .effective_preview_image()
                .map(|p| p.display().to_string());

            rt.spawn_on_main(
                async move {
                    let resp = tokio::time::timeout(
                        std::time::Duration::from_millis(1200),
                        IpcClient::send_oneshot(
                            &sock,
                            DaemonRequest::WallpaperSet {
                                path: ipc_path.clone(),
                            },
                        ),
                    )
                    .await
                    .ok()
                    .and_then(Result::ok);
                    if resp.is_none() {
                        // Persist selection when shell daemon is stopped so next session restores it.
                        let mut guard = ctrl.lock().await;
                        guard.state_mut().selection = Some(selandia_sys::WallpaperSelectionEntry {
                            path: ipc_path,
                            mode: if kind == WallpaperKind::Image {
                                "preview".to_string()
                            } else {
                                "live".to_string()
                            },
                            fallback: preview_fallback,
                        });
                        let _ = guard.save_state();
                    }
                    resp
                },
                move |resp| match (resp, kind) {
                    (Some(DaemonResponse::Ack { .. }), WallpaperKind::Image) => {
                        status_done.set_text(tr(
                            loc,
                            "已应用高清静态壁纸。",
                            "Static wallpaper applied.",
                        ));
                    }
                    (Some(DaemonResponse::Ack { .. }), WallpaperKind::Video) => {
                        status_done.set_text(tr(
                            loc,
                            "已交由桌面守护进程播放视频壁纸。",
                            "Video wallpaper started via shell daemon.",
                        ));
                    }
                    (Some(DaemonResponse::Ack { .. }), _) => {
                        status_done.set_text(tr(
                            loc,
                            "已交由桌面守护进程加载动态场景。",
                            "Dynamic scene started via shell daemon.",
                        ));
                    }
                    (Some(DaemonResponse::Error { message, .. }), _) => {
                        status_done.set_text(&message);
                    }
                    _ => {
                        status_done.set_text(tr(
                            loc,
                            "已保存壁纸选择，将在守护进程启动后生效。",
                            "Selection saved; will activate once shell daemon starts.",
                        ));
                    }
                },
            );
        });
    }

    // Wire Next Wallpaper (Cycle)
    {
        let rt = runtime.clone();
        let status_lbl = insp_status;
        cycle_btn.connect_clicked(move |_| {
            status_lbl.set_text(tr(loc, "已切换至下一张壁纸。", "Switched to next wallpaper."));
            rt.send_daemon_ipc(DaemonRequest::WallpaperCycle);
        });
    }

    // Debounced live display-prefs persister + instant IPC sync (`WallpaperReloadDisplay`)
    let display_sync_seq = Rc::new(Cell::new(0_u64));
    let persist_display_and_sync: Rc<dyn Fn(u64)> = {
        let rt = runtime.clone();
        let st_ref = Rc::clone(&wp_state);
        let seq_ref = Rc::clone(&display_sync_seq);
        let upd = Rc::clone(&update_inspector);

        Rc::new(move |debounce_ms: u64| {
            upd();
            if rt.read_only_mode {
                return;
            }
            let seq = seq_ref.get().wrapping_add(1);
            seq_ref.set(seq);
            let dispatch = {
                let rt_c = rt.clone();
                let st_c = Rc::clone(&st_ref);
                move || {
                    let (disp, wp_props) = {
                        let g = st_c.borrow();
                        (
                            g.display.clone(),
                            g.extra.get("wallpaper_properties").cloned(),
                        )
                    };
                    let ctrl = Arc::clone(&rt_c.wallpaper_ctrl);
                    let sock = rt_c.socket_path.clone();
                    rt_c.tokio_rt.spawn(async move {
                        {
                            let mut guard = ctrl.lock().await;
                            guard.state_mut().display = disp;
                            if let Some(props) = wp_props {
                                guard
                                    .state_mut()
                                    .extra
                                    .insert("wallpaper_properties".to_string(), props);
                            }
                            let _ = guard.save_state();
                        }
                        let _ = tokio::time::timeout(
                            Duration::from_millis(800),
                            IpcClient::send_oneshot(&sock, DaemonRequest::WallpaperReloadDisplay),
                        )
                        .await;
                    });
                }
            };
            if debounce_ms == 0 {
                dispatch();
            } else {
                let seq_check = Rc::clone(&seq_ref);
                glib::timeout_add_local_once(Duration::from_millis(debounce_ms), move || {
                    if seq_check.get() == seq {
                        dispatch();
                    }
                });
            }
        })
    };

    // Wire Global Fit Mode pills
    for (mode, btn) in global_mode_btns.borrow().iter() {
        let target_mode = *mode;
        let all_m = Rc::clone(&global_mode_btns);
        let st_ref = Rc::clone(&wp_state);
        let desc_lbl = mode_desc_lbl.clone();
        let sync_fn = Rc::clone(&persist_display_and_sync);
        btn.connect_clicked(move |_| {
            for (m, b) in all_m.borrow().iter() {
                set_pill_active(b, *m == target_mode);
            }
            st_ref.borrow_mut().display.mode = target_mode.as_str().to_string();
            desc_lbl.set_text(fit_mode_tooltip(target_mode, loc));
            sync_fn(0);
        });
    }

    // Wire Per-Wallpaper Alignment Override chips in Inspector
    for (mode_opt, btn) in item_fit_btns.borrow().iter() {
        let target_opt = *mode_opt;
        let sel_ref = Rc::clone(&selected_key);
        let st_ref = Rc::clone(&wp_state);
        let sync_fn = Rc::clone(&persist_display_and_sync);
        btn.connect_clicked(move |_| {
            let Some(key) = sel_ref.borrow().clone() else {
                return;
            };
            st_ref
                .borrow_mut()
                .set_per_wallpaper_alignment(&key, target_opt);
            sync_fn(0);
        });
    }

    // Wire Horizontal / Vertical Alignment & Zoom sliders + Reset Center button
    let suppress_slider_sync = Rc::new(Cell::new(false));
    {
        let st_ref = Rc::clone(&wp_state);
        let lbl = ax_val_lbl.clone();
        let sup = Rc::clone(&suppress_slider_sync);
        let sync_fn = Rc::clone(&persist_display_and_sync);
        ax_scale.connect_value_changed(move |sc| {
            let pct = sc.value().round().clamp(-100.0, 100.0);
            lbl.set_text(&format_signed_percent(pct as i32));
            if sup.get() {
                return;
            }
            st_ref.borrow_mut().display.align_x = pct / 100.0;
            sync_fn(50);
        });
    }
    {
        let st_ref = Rc::clone(&wp_state);
        let lbl = ay_val_lbl.clone();
        let sup = Rc::clone(&suppress_slider_sync);
        let sync_fn = Rc::clone(&persist_display_and_sync);
        ay_scale.connect_value_changed(move |sc| {
            let pct = sc.value().round().clamp(-100.0, 100.0);
            lbl.set_text(&format_signed_percent(pct as i32));
            if sup.get() {
                return;
            }
            st_ref.borrow_mut().display.align_y = pct / 100.0;
            sync_fn(50);
        });
    }
    {
        let st_ref = Rc::clone(&wp_state);
        let lbl = zm_val_lbl.clone();
        let sup = Rc::clone(&suppress_slider_sync);
        let sync_fn = Rc::clone(&persist_display_and_sync);
        zm_scale.connect_value_changed(move |sc| {
            let pct = sc.value().round().clamp(50.0, 250.0);
            lbl.set_text(&format!("{}%", pct as i32));
            if sup.get() {
                return;
            }
            st_ref.borrow_mut().display.zoom = pct / 100.0;
            sync_fn(50);
        });
    }
    {
        let st_ref = Rc::clone(&wp_state);
        let sync_fn = Rc::clone(&persist_display_and_sync);
        blur_switch.connect_state_set(move |_, active| {
            st_ref.borrow_mut().display.blur_backdrop = active;
            sync_fn(0);
            glib::Propagation::Proceed
        });
    }
    {
        let st_ref = Rc::clone(&wp_state);
        let sup = Rc::clone(&suppress_slider_sync);
        let ax_s = ax_scale;
        let ay_s = ay_scale;
        let zm_s = zm_scale;
        let ax_l = ax_val_lbl;
        let ay_l = ay_val_lbl;
        let zm_l = zm_val_lbl;
        let sync_fn = Rc::clone(&persist_display_and_sync);
        reset_fit_btn.connect_clicked(move |_| {
            sup.set(true);
            ax_s.set_value(0.0);
            ay_s.set_value(0.0);
            zm_s.set_value(100.0);
            ax_l.set_text("0%");
            ay_l.set_text("0%");
            zm_l.set_text("100%");
            sup.set(false);
            {
                let mut g = st_ref.borrow_mut();
                g.display.align_x = 0.0;
                g.display.align_y = 0.0;
                g.display.zoom = 1.0;
            }
            sync_fn(0);
        });
    }

    // Wire Playlist Rotation (Off / On Finish / Timer), Shuffle, Auto-Pause Fullscreen, and Auto-Mute Audio
    let persist_playlist_and_engine: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let st_ref = Rc::clone(&wp_state);
        let badge = pl_status_badge;
        let finish_hint = finish_hint_lbl;

        Rc::new(move || {
            let snap = st_ref.borrow().clone();
            badge.set_text(&format_playlist_badge(
                snap.playlist.enabled,
                &snap.playlist.trigger,
                snap.playlist.minutes,
                &snap.playlist.order,
                loc,
            ));
            finish_hint.set_visible(snap.playlist.is_finite_playback());
            if rt.read_only_mode {
                return;
            }
            let ctrl = Arc::clone(&rt.wallpaper_ctrl);
            let sock = rt.socket_path.clone();
            rt.tokio_rt.spawn(async move {
                {
                    let mut guard = ctrl.lock().await;
                    guard.state_mut().playlist = snap.playlist;
                    guard.state_mut().engine = snap.engine;
                    let _ = guard.save_state();
                }
                let _ = tokio::time::timeout(
                    Duration::from_millis(800),
                    IpcClient::send_oneshot(&sock, DaemonRequest::WallpaperReloadDisplay),
                )
                .await;
            });
        })
    };

    for (opt, btn) in timer_btns.borrow().iter() {
        let target_opt = *opt;
        let all_t = Rc::clone(&timer_btns);
        let st_ref = Rc::clone(&wp_state);
        let save = Rc::clone(&persist_playlist_and_engine);

        btn.connect_clicked(move |_| {
            for (o, b) in all_t.borrow().iter() {
                set_pill_active(b, *o == target_opt);
            }
            {
                let mut g = st_ref.borrow_mut();
                match target_opt {
                    RotationOption::Off => g.playlist.enabled = false,
                    RotationOption::OnFinish => {
                        g.playlist.enabled = true;
                        g.playlist.trigger = PlaylistTrigger::Finished.as_legacy_str().to_string();
                    }
                    RotationOption::Interval(iv) => {
                        g.playlist.enabled = true;
                        g.playlist.trigger = PlaylistTrigger::Timer.as_legacy_str().to_string();
                        g.playlist.minutes = iv.minutes();
                    }
                }
            }
            save();
        });
    }

    {
        let st_ref = Rc::clone(&wp_state);
        let save = Rc::clone(&persist_playlist_and_engine);
        shuffle_switch.connect_state_set(move |_, active| {
            let order = if active {
                PlaylistOrder::Shuffle
            } else {
                PlaylistOrder::Sequential
            };
            st_ref.borrow_mut().playlist.order = order.as_legacy_str().to_string();
            save();
            glib::Propagation::Proceed
        });
    }
    {
        let st_ref = Rc::clone(&wp_state);
        let save = Rc::clone(&persist_playlist_and_engine);
        pause_switch.connect_state_set(move |_, active| {
            st_ref.borrow_mut().engine.pause_fullscreen = active;
            save();
            glib::Propagation::Proceed
        });
    }
    {
        let st_ref = Rc::clone(&wp_state);
        let save = Rc::clone(&persist_playlist_and_engine);
        mute_switch.connect_state_set(move |_, active| {
            st_ref.borrow_mut().engine.auto_mute = active;
            save();
            glib::Propagation::Proceed
        });
    }

    scroller
}

fn format_scene_layer_badge(is_bottom: bool, mouse_on: bool, locale: UiLocale) -> &'static str {
    match (is_bottom, mouse_on, locale) {
        (true, true, UiLocale::ZhCn) => "底部交互层 · X-Ray 鼠标可用",
        (true, false, UiLocale::ZhCn) => "底部交互层 · 鼠标交互已关闭",
        (false, _, UiLocale::ZhCn) => "背景概览层 · 不接收桌面鼠标",
        (true, true, UiLocale::EnUs) => "Bottom Layer · X-Ray Active",
        (true, false, UiLocale::EnUs) => "Bottom Layer · Mouse Disabled",
        (false, _, UiLocale::EnUs) => "Background Layer · No Pointer",
    }
}

fn build_toggle_subcard(title: &str, subtitle: &str, active: bool) -> (gtk4::Box, gtk4::Switch) {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    row.add_css_class("nyx-subcard");
    row.set_hexpand(true);
    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    col.set_hexpand(true);
    let t_lbl = gtk4::Label::new(Some(title));
    t_lbl.add_css_class("nyx-nav-title");
    t_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&t_lbl, 24);
    let s_lbl = gtk4::Label::new(Some(subtitle));
    s_lbl.add_css_class("nyx-caption");
    s_lbl.set_halign(gtk4::Align::Start);
    s_lbl.set_wrap(true);
    s_lbl.set_xalign(0.0);
    col.append(&t_lbl);
    col.append(&s_lbl);
    let sw = gtk4::Switch::builder()
        .active(active)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&sw);
    row.append(&col);
    row.append(&sw);
    (row, sw)
}

fn format_scene_slider_value(v: f64, precision: usize) -> String {
    if precision == 0 {
        format!("{}", v.round() as i64)
    } else {
        let s = format!("{v:.precision$}");
        let trimmed = s.trim_end_matches('0').trim_end_matches('.');
        if trimmed.is_empty() || trimmed == "-0" {
            "0".to_string()
        } else {
            trimmed.to_string()
        }
    }
}

fn parse_lwe_rgb_tuple(raw: &str) -> (f64, f64, f64) {
    let mut parts = raw
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse::<f64>().ok())
        .filter(|v| v.is_finite());
    let mut r = parts.next().unwrap_or(0.5);
    let mut g = parts.next().unwrap_or(0.6);
    let mut b = parts.next().unwrap_or(0.8);
    if r > 1.0 || g > 1.0 || b > 1.0 {
        r /= 255.0;
        g /= 255.0;
        b /= 255.0;
    }
    (r.clamp(0.0, 1.0), g.clamp(0.0, 1.0), b.clamp(0.0, 1.0))
}

fn format_playlist_badge(
    enabled: bool,
    trigger: &str,
    minutes: u32,
    order: &str,
    locale: UiLocale,
) -> String {
    if !enabled {
        return tr(locale, "轮播：已关闭", "Rotation: Off").to_string();
    }
    let is_shuffle = PlaylistOrder::from_legacy(order) == PlaylistOrder::Shuffle;
    if PlaylistTrigger::from_legacy(trigger) == PlaylistTrigger::Finished {
        return match locale {
            UiLocale::ZhCn => format!(
                "播完切换 · {}",
                if is_shuffle { "随机顺序" } else { "顺序播放" }
            ),
            UiLocale::EnUs => format!(
                "On Finish · {}",
                if is_shuffle { "Shuffle" } else { "Sequential" }
            ),
        };
    }
    match locale {
        UiLocale::ZhCn => format!(
            "每 {} 分钟 · {}",
            minutes.max(1),
            if is_shuffle { "随机顺序" } else { "顺序播放" }
        ),
        UiLocale::EnUs => format!(
            "Every {}m · {}",
            minutes.max(1),
            if is_shuffle { "Shuffle" } else { "Sequential" }
        ),
    }
}

fn build_gallery_tile(
    runtime: &StudioRuntime,
    item: &WallpaperItem,
    idx: usize,
    is_selected: bool,
    locale: UiLocale,
) -> gtk4::Button {
    let btn = gtk4::Button::new();
    btn.add_css_class("nyx-wallpaper-tile");
    if is_selected {
        btn.add_css_class("selected");
    }
    set_pointer(&btn);

    let vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    let pic = gtk4::Picture::builder()
        .content_fit(gtk4::ContentFit::Contain)
        .can_shrink(true)
        .hexpand(true)
        .build();
    pic.set_size_request(152, 86);
    pic.set_overflow(gtk4::Overflow::Hidden);

    let meta_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    let title_txt = localize_wallpaper_title(item, idx, locale);
    let title_lbl = gtk4::Label::new(Some(&title_txt));
    title_lbl.add_css_class("nyx-caption");
    title_lbl.add_css_class("nyx-user-content");
    title_lbl.set_halign(gtk4::Align::Start);
    title_lbl.set_hexpand(true);
    title_lbl.set_tooltip_text(Some(&title_txt));
    configure_ellipsize(&title_lbl, 15);

    let tag_lbl = gtk4::Label::new(Some(wallpaper_kind_label(item.kind, locale)));
    tag_lbl.add_css_class("nyx-badge");

    meta_row.append(&title_lbl);
    meta_row.append(&tag_lbl);

    vbox.append(&pic);
    vbox.append(&meta_row);
    btn.set_child(Some(&vbox));

    if let Some(preview) = item.effective_preview_image().map(PathBuf::from) {
        load_picture_async(runtime, &pic, preview);
    }

    btn
}

fn fit_mode_label(mode: WallpaperFitMode, locale: UiLocale) -> &'static str {
    match (mode, locale) {
        (WallpaperFitMode::Auto, UiLocale::ZhCn) => "智能适配",
        (WallpaperFitMode::Contain, UiLocale::ZhCn) => "完整显示",
        (WallpaperFitMode::Cover, UiLocale::ZhCn) => "等比填充",
        (WallpaperFitMode::Stretch, UiLocale::ZhCn) => "拉伸铺满",
        (WallpaperFitMode::Center, UiLocale::ZhCn) => "原始居中",
        (WallpaperFitMode::Auto, UiLocale::EnUs) => "Smart Auto",
        (WallpaperFitMode::Contain, UiLocale::EnUs) => "Fit Complete",
        (WallpaperFitMode::Cover, UiLocale::EnUs) => "Fill Crop",
        (WallpaperFitMode::Stretch, UiLocale::EnUs) => "Stretch",
        (WallpaperFitMode::Center, UiLocale::EnUs) => "Center",
    }
}

fn fit_mode_tooltip(mode: WallpaperFitMode, locale: UiLocale) -> &'static str {
    match (mode, locale) {
        (WallpaperFitMode::Auto, UiLocale::ZhCn) => {
            "比例接近当前屏幕时自动等比铺满；竖屏、方图或超宽比例差异较大时自动完整显示，避免裁切主体。"
        }
        (WallpaperFitMode::Contain, UiLocale::ZhCn) => {
            "始终完整显示整张壁纸，绝不裁切任何画面边缘。"
        }
        (WallpaperFitMode::Cover, UiLocale::ZhCn) => {
            "按比例放大铺满整块屏幕无黑边，可配合水平/垂直位置滑块保留人物或主体焦点。"
        }
        (WallpaperFitMode::Stretch, UiLocale::ZhCn) => {
            "强制拉伸至显示器分辨率，铺满全屏但可能改变画面比例。"
        }
        (WallpaperFitMode::Center, UiLocale::ZhCn) => {
            "保持原始像素比例居中显示，超出屏幕分辨率时自动等比缩小。"
        }
        (WallpaperFitMode::Auto, UiLocale::EnUs) => {
            "Uses proportional Fill when aspect ratio matches the display, and Fit Complete for portrait/square/ultrawide assets to prevent cropping."
        }
        (WallpaperFitMode::Contain, UiLocale::EnUs) => {
            "Always displays 100% of the wallpaper with zero edge cropping."
        }
        (WallpaperFitMode::Cover, UiLocale::EnUs) => {
            "Fills the entire display edge-to-edge; combine with alignment sliders to keep faces centered."
        }
        (WallpaperFitMode::Stretch, UiLocale::EnUs) => {
            "Stretches wallpaper to exact display bounds without preserving aspect ratio."
        }
        (WallpaperFitMode::Center, UiLocale::EnUs) => {
            "Centers at native pixel size and proportionally downscales oversized media."
        }
    }
}

fn format_signed_percent(pct: i32) -> String {
    if pct > 0 {
        format!("+{pct}%")
    } else {
        format!("{pct}%")
    }
}

fn build_fit_slider_card(
    title: &str,
    min: f64,
    max: f64,
    step: f64,
    initial: f64,
    initial_badge: String,
) -> (gtk4::Box, gtk4::Scale, gtk4::Label) {
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    card.add_css_class("nyx-subcard");
    card.set_hexpand(true);

    let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let lbl = gtk4::Label::new(Some(title));
    lbl.add_css_class("nyx-caption");
    lbl.set_halign(gtk4::Align::Start);
    lbl.set_hexpand(true);
    let val = gtk4::Label::new(Some(&initial_badge));
    val.add_css_class("nyx-badge");
    val.add_css_class("nyx-tabular");
    top.append(&lbl);
    top.append(&val);

    let scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, min, max, step);
    scale.set_draw_value(false);
    scale.set_value(initial.clamp(min, max));
    scale.set_hexpand(true);
    set_pointer(&scale);

    card.append(&top);
    card.append(&scale);
    (card, scale, val)
}

fn resolve_primary_output_info(outputs: &[NiriOutput]) -> Option<(&str, u32, u32, f64)> {
    let out = outputs.first()?;
    let scale = out.logical.as_ref().map_or(1.0, |l| l.scale);
    let rotated = out.logical.as_ref().is_some_and(|l| {
        let t = l.transform.to_ascii_lowercase();
        t.contains("90") || t.contains("270")
    });
    if let Some(idx) = out.current_mode
        && let Some(m) = out.modes.get(idx)
        && m.width > 0
        && m.height > 0
    {
        let (w, h) = (u32::from(m.width), u32::from(m.height));
        return Some((out.name.as_str(), if rotated { h } else { w }, if rotated { w } else { h }, scale));
    }
    let log = out.logical.as_ref()?;
    if log.width > 0 && log.height > 0 {
        Some((out.name.as_str(), log.width, log.height, scale))
    } else {
        None
    }
}

fn load_picture_async(runtime: &StudioRuntime, pic: &gtk4::Picture, path: PathBuf) {
    let pic_weak = pic.downgrade();
    runtime.spawn_on_main(
        async move { tokio::fs::read(&path).await.ok() },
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
}
