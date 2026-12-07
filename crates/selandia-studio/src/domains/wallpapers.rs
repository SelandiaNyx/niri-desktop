//! Domain 2 — Wallpapers & Dynamic Workshop (`StudioTab::Wallpapers`):
//! - Wired to `selandia_sys::wallpaper_engine` (`WallpaperStateFile`, Steam Workshop `431960`, local dirs)
//! - Filter chips (`全部 / 静态图片 / 视频壁纸 / 动态场景 / 仅看收藏`) & keyword search
//! - Async thumbnail gallery + Inspector pane (resolution, type, source, tags, favorite toggle, apply button)
//! - Playlist timer (`关闭 / 5分钟 / 15分钟 / 30分钟 / 1小时`) & Shuffle switch
//! - Fullscreen/Maximized Auto-Pause (`全屏或最大化时自动暂停`) & Audio/Gaming Smart Auto-Mute (`其他应用播放音频或游戏时自动静音`)

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gtk4::prelude::*;
use selandia_design::tr;
use selandia_ipc::{DaemonRequest, UiLocale};
use selandia_sys::{
    PlaylistInterval, PlaylistOrder, WallpaperItem, WallpaperKind, WallpaperLibraryFilter,
    WallpaperRenderAction, WallpaperStateFile, filter_wallpaper_items,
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
    StaticImage,
    Video,
    Scene,
    FavoritesOnly,
}

impl FilterChip {
    const ALL: [Self; 5] = [
        Self::All,
        Self::StaticImage,
        Self::Video,
        Self::Scene,
        Self::FavoritesOnly,
    ];

    fn label(self, locale: UiLocale) -> &'static str {
        match (self, locale) {
            (Self::All, UiLocale::ZhCn) => "全部",
            (Self::StaticImage, UiLocale::ZhCn) => "静态图片",
            (Self::Video, UiLocale::ZhCn) => "视频壁纸",
            (Self::Scene, UiLocale::ZhCn) => "动态场景",
            (Self::FavoritesOnly, UiLocale::ZhCn) => "仅看收藏",
            (Self::All, UiLocale::EnUs) => "All",
            (Self::StaticImage, UiLocale::EnUs) => "Static Images",
            (Self::Video, UiLocale::EnUs) => "Video Wallpapers",
            (Self::Scene, UiLocale::EnUs) => "Dynamic Scenes",
            (Self::FavoritesOnly, UiLocale::EnUs) => "Favorites Only",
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
    let assets_dir: Option<PathBuf> = initial.wallpaper_library.assets_dir.clone();
    let active_chip = Rc::new(Cell::new(FilterChip::All));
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

    // Filter chips + Search Entry
    let filter_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    filter_row.set_hexpand(true);

    let chip_buttons: Rc<RefCell<Vec<(FilterChip, gtk4::Button)>>> =
        Rc::new(RefCell::new(Vec::new()));
    for chip in FilterChip::ALL {
        let btn = make_pill_button(chip.label(loc), chip == FilterChip::All);
        filter_row.append(&btn);
        chip_buttons.borrow_mut().push((chip, btn));
    }

    let search_entry = gtk4::SearchEntry::builder()
        .placeholder_text(tr(
            loc,
            "搜索壁纸标题、标签或工坊编号…",
            "Search wallpaper title, tag, or Workshop ID...",
        ))
        .hexpand(true)
        .build();
    filter_row.append(&search_entry);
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
        .content_fit(gtk4::ContentFit::Cover)
        .can_shrink(true)
        .hexpand(true)
        .build();
    insp_pic.set_size_request(242, 136);
    insp_pic.set_overflow(gtk4::Overflow::Hidden);

    let insp_title = gtk4::Label::new(Some(tr(loc, "未选择壁纸", "No Wallpaper Selected")));
    insp_title.add_css_class("nyx-nav-title");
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

    let insp_tags = gtk4::Label::new(Some(tr(loc, "标签：桌面精选", "Tags: Curated")));
    insp_tags.add_css_class("nyx-caption");
    insp_tags.set_halign(gtk4::Align::Start);
    configure_ellipsize(&insp_tags, 32);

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
    inspector.append(&insp_btn_row);
    inspector.append(&insp_status);

    split.append(&gallery_scroll);
    split.append(&inspector);
    gal_body.append(&split);
    page.append(&gal_card);

    // ========================================================================
    // Card 2: Playlist Scheduler, Shuffle & Smart Fullscreen Pause / Audio Mute
    // ========================================================================
    let (play_card, play_actions, play_body) = build_section_card(
        tr(
            loc,
            "定时轮播与智能节能策略",
            "Playlist Timer & Smart Power/Audio Policies",
        ),
        Some(tr(
            loc,
            "配置自动轮换周期、随机播放，以及全屏应用遮挡暂停和媒体发声自动静音。",
            "Configure automatic wallpaper rotation, shuffle order, fullscreen occlusion pause, and smart audio mute.",
        )),
    );
    coord.register_card("wallpapers-playlist", &scroller, &play_card);

    let init_pl = initial.wallpaper_state.playlist.clone();
    let pl_status_badge = gtk4::Label::new(Some(&format_playlist_badge(
        init_pl.enabled,
        init_pl.minutes,
        &init_pl.order,
        loc,
    )));
    pl_status_badge.add_css_class("nyx-badge");
    play_actions.append(&pl_status_badge);

    // Timer interval pills (`Off / 5m / 15m / 30m / 1h`) + Shuffle switch
    let timer_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let timer_lbl = gtk4::Label::new(Some(tr(loc, "自动轮播周期：", "Rotation Timer:")));
    timer_lbl.add_css_class("nyx-caption");
    timer_row.append(&timer_lbl);

    let timer_choices: [(Option<PlaylistInterval>, &'static str, &'static str); 5] = [
        (None, "关闭", "Off"),
        (Some(PlaylistInterval::Min5), "5分钟", "5 min"),
        (Some(PlaylistInterval::Min15), "15分钟", "15 min"),
        (Some(PlaylistInterval::Min30), "30分钟", "30 min"),
        (Some(PlaylistInterval::Hour1), "1小时", "1 hour"),
    ];
    type TimerButtonList = Rc<RefCell<Vec<(Option<PlaylistInterval>, gtk4::Button)>>>;
    let timer_btns: TimerButtonList = Rc::new(RefCell::new(Vec::new()));
    for (iv_opt, zh_t, en_t) in timer_choices {
        let is_cur = match iv_opt {
            None => !init_pl.enabled,
            Some(iv) => init_pl.enabled && init_pl.minutes == iv.minutes(),
        };
        let b = make_pill_button(tr(loc, zh_t, en_t), is_cur);
        timer_row.append(&b);
        timer_btns.borrow_mut().push((iv_opt, b));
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
        let sel_ref = Rc::clone(&selected_key);
        let insp_pic = insp_pic.clone();
        let insp_title = insp_title.clone();
        let insp_kind_badge = insp_kind_badge.clone();
        let insp_res_badge = insp_res_badge.clone();
        let insp_meta = insp_meta.clone();
        let insp_tags = insp_tags.clone();
        let fav_btn = fav_btn.clone();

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
                return;
            };

            insp_title.set_text(&localize_wallpaper_title(item, idx, loc));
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
        let sel_ref = Rc::clone(&selected_key);
        let search_w = search_entry.clone();
        let flow_w = flow.clone();
        let hero_b = hero_badge.clone();
        let upd_insp = Rc::clone(&update_inspector);

        Rc::new(move || {
            while let Some(child) = flow_w.first_child() {
                flow_w.remove(&child);
            }

            let chip = chip_ref.get();
            let filter = WallpaperLibraryFilter {
                kind: match chip {
                    FilterChip::All | FilterChip::FavoritesOnly => None,
                    FilterChip::StaticImage => Some(WallpaperKind::Image),
                    FilterChip::Video => Some(WallpaperKind::Video),
                    FilterChip::Scene => Some(WallpaperKind::Scene),
                },
                aspect: None,
                favorites_only: chip == FilterChip::FavoritesOnly,
                query: search_w.text().to_string(),
            };

            let items_guard = lib_ref.borrow();
            let st_guard = st_ref.borrow();
            let filtered = filter_wallpaper_items(&items_guard, &filter, &st_guard.rating_filter);

            hero_b.set_text(&match loc {
                UiLocale::ZhCn => format!("显示 {} / {} 项", filtered.len(), items_guard.len()),
                UiLocale::EnUs => format!("{} / {} Items", filtered.len(), items_guard.len()),
            });

            let cur_sel = sel_ref.borrow().clone();
            let tile_btns: Rc<RefCell<Vec<(String, gtk4::Button)>>> =
                Rc::new(RefCell::new(Vec::new()));

            for (idx, item) in filtered.into_iter().take(24).enumerate() {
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

    // Wire filter chips & search
    for (chip, btn) in chip_buttons.borrow().iter() {
        let target = *chip;
        let chip_ref = Rc::clone(&active_chip);
        let all_c = Rc::clone(&chip_buttons);
        let reb = Rc::clone(&rebuild_gallery);
        btn.connect_clicked(move |_| {
            chip_ref.set(target);
            for (c, b) in all_c.borrow().iter() {
                set_pill_active(b, *c == target);
            }
            reb();
        });
    }
    {
        let reb = Rc::clone(&rebuild_gallery);
        search_entry.connect_search_changed(move |_| reb());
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

    // Wire Apply Wallpaper button
    {
        let rt = runtime.clone();
        let lib_ref = Rc::clone(&library_items);
        let sel_ref = Rc::clone(&selected_key);
        let status_lbl = insp_status.clone();
        let assets = assets_dir;

        apply_wp_btn.connect_clicked(move |_| {
            let item_opt = {
                let items = lib_ref.borrow();
                let sel = sel_ref.borrow().clone();
                sel.as_deref()
                    .and_then(|k| items.iter().find(|i| i.canonical_key == k))
                    .or_else(|| items.first())
                    .cloned()
            };
            let Some(item) = item_opt else {
                return;
            };
            if rt.read_only_mode {
                status_lbl.set_text(tr(loc, "预览模式：已验证壁纸参数。", "Preview mode: parameters verified."));
                return;
            }

            let ipc_path = item
                .effective_preview_image()
                .unwrap_or(&item.media_path)
                .display()
                .to_string();
            rt.send_daemon_ipc(DaemonRequest::WallpaperSet { path: ipc_path });

            let ctrl = Arc::clone(&rt.wallpaper_ctrl);
            let assets_c = assets.clone();
            let status_done = status_lbl.clone();
            rt.spawn_on_main(
                async move {
                    let mut guard = ctrl.lock().await;
                    guard
                        .apply_wallpaper(&item, None, assets_c.as_deref())
                        .await
                },
                move |res| match res {
                    Ok(WallpaperRenderAction::NativeGtkCrossfade { .. }) => {
                        status_done.set_text(tr(loc, "已应用高清静态壁纸。", "Static backdrop applied."));
                    }
                    Ok(WallpaperRenderAction::ExternalMpvpaper { pid, .. }) => {
                        status_done.set_text(&match loc {
                            UiLocale::ZhCn => format!("已启动 mpvpaper 硬件视频壁纸 (PID {pid})。"),
                            UiLocale::EnUs => format!("Started mpvpaper video wallpaper (PID {pid})."),
                        });
                    }
                    Ok(WallpaperRenderAction::ExternalSceneEngine { pid, .. }) => {
                        status_done.set_text(&match loc {
                            UiLocale::ZhCn => format!("已启动 linux-wallpaperengine 场景 (PID {pid})。"),
                            UiLocale::EnUs => format!("Started linux-wallpaperengine scene (PID {pid})."),
                        });
                    }
                    Ok(WallpaperRenderAction::FallbackPreview {
                        status_zh,
                        status_en,
                        ..
                    }) => {
                        status_done.set_text(if loc.is_zh() { &status_zh } else { &status_en });
                    }
                    Err(_) => {
                        status_done.set_text(tr(loc, "应用壁纸时遇到读写错误。", "Failed to apply wallpaper."));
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

    // Wire Playlist Timer, Shuffle, Auto-Pause Fullscreen, and Auto-Mute Audio
    let persist_playlist_and_engine: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let st_ref = Rc::clone(&wp_state);
        let badge = pl_status_badge;

        Rc::new(move || {
            let snap = st_ref.borrow().clone();
            badge.set_text(&format_playlist_badge(
                snap.playlist.enabled,
                snap.playlist.minutes,
                &snap.playlist.order,
                loc,
            ));
            if rt.read_only_mode {
                return;
            }
            let ctrl = Arc::clone(&rt.wallpaper_ctrl);
            rt.tokio_rt.spawn(async move {
                let mut guard = ctrl.lock().await;
                guard.state_mut().playlist = snap.playlist;
                guard.state_mut().engine = snap.engine;
                let _ = guard.save_state();
            });
        })
    };

    for (iv_opt, btn) in timer_btns.borrow().iter() {
        let target_iv = *iv_opt;
        let all_t = Rc::clone(&timer_btns);
        let st_ref = Rc::clone(&wp_state);
        let save = Rc::clone(&persist_playlist_and_engine);

        btn.connect_clicked(move |_| {
            for (iv, b) in all_t.borrow().iter() {
                set_pill_active(b, *iv == target_iv);
            }
            {
                let mut g = st_ref.borrow_mut();
                match target_iv {
                    None => g.playlist.enabled = false,
                    Some(iv) => {
                        g.playlist.enabled = true;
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

fn format_playlist_badge(enabled: bool, minutes: u32, order: &str, locale: UiLocale) -> String {
    if !enabled {
        return tr(locale, "轮播：已关闭", "Rotation: Off").to_string();
    }
    let is_shuffle = PlaylistOrder::from_legacy(order) == PlaylistOrder::Shuffle;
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
        .content_fit(gtk4::ContentFit::Cover)
        .can_shrink(true)
        .hexpand(true)
        .build();
    pic.set_size_request(152, 86);
    pic.set_overflow(gtk4::Overflow::Hidden);

    let meta_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    let title_txt = localize_wallpaper_title(item, idx, locale);
    let title_lbl = gtk4::Label::new(Some(&title_txt));
    title_lbl.add_css_class("nyx-caption");
    title_lbl.set_halign(gtk4::Align::Start);
    title_lbl.set_hexpand(true);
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
