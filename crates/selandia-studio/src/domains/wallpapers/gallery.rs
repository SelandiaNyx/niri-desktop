//! Domain 2 Submodule (Sub-tab 1 `"gallery"`) — Local `~/Pictures/Wallpapers` & Steam Workshop
//! `431960` Thumbnail Gallery, Search/Filter Bar, SHA-256 Import/Deduplication, and Inspector Pane
//! (`wallpapers-gallery`).
//!
//! - **What this file owns**:
//!   - Backend status badge + `Next Wallpaper` quick cycle button.
//!   - Safe local wallpaper import (`~/Pictures/Wallpapers` SHA-256 deduplicated), `Open Folder`,
//!     `Rescan`, and `Remove Duplicates…` (dry-run + `confirm_destructive` + Trash).
//!   - 8 `FilterChip` selectors, Workshop age-rating toggles, keyword search, and 96-entry LRU
//!     async thumbnail grid (`FlowBox`) with pagination (`Load More`).
//!   - Right-hand Inspector Pane with per-wallpaper fit override pills, favorite toggle, playlist
//!     membership toggle, and quick `Apply Wallpaper` action.
//! - **Explicitly does NOT own**: Global display fit sliders (`scene_controls.rs`), playlist queue
//!   scheduling (`playlist_schedule.rs`), or per-output assignment (`output_policies.rs`).
//! - **Fault-isolation & safety boundaries**: Uses `coord.spawn_scoped` for background library
//!   scans and `gio::File::trash` for duplicate cleanup; marks user filenames/titles with
//!   `.nyx-user-content` so strict single-language copy auditing never flags local filenames.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk4::prelude::*;
use selandia_design::tr;
use selandia_ipc::{DaemonRequest, DaemonResponse, IpcClient, UiLocale};
use selandia_sys::{
    WallpaperFitMode, WallpaperItem, WallpaperKind, WallpaperLibraryFilter, WallpaperSource,
    default_local_wallpapers_dir, describe_standalone_media_file, filter_wallpaper_items,
    find_local_wallpaper_duplicates, import_file_to_local_wallpapers_dir,
    resolve_effective_fit_mode, scan_wallpaper_library,
};

use crate::domains::{
    DomainCoordinator, build_section_card, confirm_destructive, configure_ellipsize,
    make_pill_button, safe_icon, set_badge_state, set_pill_active, set_pointer,
};
use crate::i18n_helpers::{
    format_bytes_compact, localize_wallpaper_tags, localize_wallpaper_title,
    wallpaper_aspect_label, wallpaper_kind_label, wallpaper_resolution_label,
    wallpaper_source_label,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

use super::{
    ThumbCache, WallpaperDomainShared, fit_mode_label, format_wallpaper_backend_badge,
    load_thumbnail_async, set_flow_children_unfocusable,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FilterChip {
    All,
    LocalOnly,
    WorkshopOnly,
    StaticImage,
    Video,
    Scene,
    FavoritesOnly,
    PlaylistOnly,
}

impl FilterChip {
    const ALL: [Self; 8] = [
        Self::All,
        Self::LocalOnly,
        Self::WorkshopOnly,
        Self::StaticImage,
        Self::Video,
        Self::Scene,
        Self::FavoritesOnly,
        Self::PlaylistOnly,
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
            (Self::PlaylistOnly, UiLocale::ZhCn) => "播放列表",
            (Self::All, UiLocale::EnUs) => "All",
            (Self::LocalOnly, UiLocale::EnUs) => "Local",
            (Self::WorkshopOnly, UiLocale::EnUs) => "Workshop",
            (Self::StaticImage, UiLocale::EnUs) => "Static",
            (Self::Video, UiLocale::EnUs) => "Video",
            (Self::Scene, UiLocale::EnUs) => "Scene",
            (Self::FavoritesOnly, UiLocale::EnUs) => "Favorites",
            (Self::PlaylistOnly, UiLocale::EnUs) => "Playlist",
        }
    }
}

struct GalleryTileContext<'a> {
    runtime: &'a StudioRuntime,
    locale: UiLocale,
    seq_guard: Option<(Rc<Cell<u64>>, u64)>,
    thumb_cache: Option<&'a Rc<RefCell<ThumbCache>>>,
}

pub(super) fn build_gallery_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    shared: &WallpaperDomainShared,
    loc: UiLocale,
) -> gtk4::Box {
    let active_chip = Rc::new(Cell::new(FilterChip::All));
    let visible_limit = Rc::new(Cell::new(72_usize));

    let (gal_card, gal_actions, gal_body) = build_section_card(
        tr(loc, "壁纸库与详情检视", "Wallpaper Gallery & Inspector"),
        Some(tr(
            loc,
            "按类型或收藏筛选壁纸，在右侧检视面板中查看分辨率、标签、收藏状态并一键应用。",
            "Filter by media type or favorites, inspect resolution and tags, and apply with one click.",
        )),
    );

    let backends = shared.backends;
    let lwe_installed = backends.linux_wallpaperengine;
    let (backend_kind, backend_txt, backend_tip) = format_wallpaper_backend_badge(backends, loc);
    let backend_badge = gtk4::Label::new(None);
    set_badge_state(&backend_badge, backend_kind, backend_txt);
    backend_badge.set_tooltip_text(Some(backend_tip));
    gal_actions.append(&backend_badge);

    let cycle_btn = gtk4::Button::with_label(tr(loc, "切换下一张", "Next Wallpaper"));
    cycle_btn.add_css_class("nyx-pill-btn");
    set_pointer(&cycle_btn);
    gal_actions.append(&cycle_btn);

    // Strictly fixed local wallpaper toolbar (wrapping FlowBox + SearchEntry prevents overflow)
    let local_bar = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    local_bar.set_hexpand(true);

    let local_actions_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .min_children_per_line(1)
        .max_children_per_line(4)
        .column_spacing(6)
        .row_spacing(6)
        .homogeneous(false)
        .hexpand(true)
        .build();

    let import_file_btn = gtk4::Button::with_label(tr(loc, "导入本地壁纸", "Import Wallpaper"));
    import_file_btn.add_css_class("nyx-action-primary");
    set_pointer(&import_file_btn);
    local_actions_flow.insert(&import_file_btn, -1);

    let open_dir_btn = gtk4::Button::with_label(tr(loc, "打开目录", "Open Folder"));
    open_dir_btn.add_css_class("nyx-pill-btn");
    set_pointer(&open_dir_btn);
    local_actions_flow.insert(&open_dir_btn, -1);

    let rescan_btn = gtk4::Button::with_label(tr(loc, "重新扫描", "Rescan"));
    rescan_btn.add_css_class("nyx-pill-btn");
    set_pointer(&rescan_btn);
    local_actions_flow.insert(&rescan_btn, -1);

    let dedupe_btn = gtk4::Button::with_label(tr(loc, "清理重复…", "Remove Duplicates…"));
    dedupe_btn.add_css_class("nyx-action-danger");
    set_pointer(&dedupe_btn);
    local_actions_flow.insert(&dedupe_btn, -1);
    set_flow_children_unfocusable(&local_actions_flow);

    let search_entry = gtk4::SearchEntry::builder()
        .placeholder_text(tr(
            loc,
            "搜索壁纸标题、标签或工坊编号…",
            "Search wallpaper title, tag, or Workshop ID...",
        ))
        .hexpand(true)
        .build();
    local_bar.append(&local_actions_flow);
    local_bar.append(&search_entry);
    gal_body.append(&local_bar);

    // Locked directory badge + Steam Workshop rating filter toggles
    let meta_strip = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .min_children_per_line(1)
        .max_children_per_line(2)
        .column_spacing(10)
        .row_spacing(6)
        .homogeneous(false)
        .hexpand(true)
        .build();

    let dir_group = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let fixed_dir_lbl = gtk4::Label::new(Some(tr(loc, "本地目录（固定）", "Local directory (fixed)")));
    fixed_dir_lbl.add_css_class("nyx-caption");
    dir_group.append(&fixed_dir_lbl);

    let fixed_dir_path = default_local_wallpapers_dir();
    let fixed_dir_full = fixed_dir_path.display().to_string();
    let fixed_dir_display = std::env::var_os("HOME")
        .map(PathBuf::from)
        .and_then(|home| {
            fixed_dir_path
                .strip_prefix(&home)
                .ok()
                .map(|rel| format!("~/{}", rel.display()))
        })
        .unwrap_or_else(|| fixed_dir_full.clone());
    let fixed_dir_badge = gtk4::Label::new(Some(&fixed_dir_display));
    fixed_dir_badge.add_css_class("nyx-badge");
    fixed_dir_badge.add_css_class("nyx-user-content");
    fixed_dir_badge.set_tooltip_text(Some(&fixed_dir_full));
    dir_group.append(&fixed_dir_badge);

    let rating_group = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let rating_lbl = gtk4::Label::new(Some(tr(loc, "工坊分级", "Workshop rating")));
    rating_lbl.add_css_class("nyx-caption");
    rating_group.append(&rating_lbl);

    let init_rf = initial.wallpaper_state.rating_filter.clone();
    let rf_everyone_btn = make_pill_button(tr(loc, "全年龄", "Everyone"), init_rf.everyone);
    let rf_question_btn = make_pill_button(tr(loc, "轻度", "Questionable"), init_rf.questionable);
    let rf_mature_btn = make_pill_button(tr(loc, "成人", "Mature"), init_rf.mature);
    rating_group.append(&rf_everyone_btn);
    rating_group.append(&rf_question_btn);
    rating_group.append(&rf_mature_btn);

    meta_strip.insert(&dir_group, -1);
    meta_strip.insert(&rating_group, -1);
    set_flow_children_unfocusable(&meta_strip);
    gal_body.append(&meta_strip);

    // Source & media-type filter chips
    let filter_row = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .min_children_per_line(1)
        .max_children_per_line(8)
        .column_spacing(6)
        .row_spacing(6)
        .homogeneous(false)
        .hexpand(true)
        .build();

    let chip_buttons: Rc<RefCell<Vec<(FilterChip, gtk4::Button)>>> =
        Rc::new(RefCell::new(Vec::new()));
    for chip in FilterChip::ALL {
        let btn = make_pill_button(chip.label(loc), chip == FilterChip::All);
        filter_row.insert(&btn, -1);
        chip_buttons.borrow_mut().push((chip, btn));
    }
    set_flow_children_unfocusable(&filter_row);
    gal_body.append(&filter_row);

    // Split Gallery (left) + Inspector Pane (right)
    let split = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    split.set_hexpand(true);

    let gallery_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(340)
        .max_content_height(430)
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
    let insp_kind_badge = gtk4::Label::new(None);
    insp_kind_badge.add_css_class("nyx-badge");
    insp_kind_badge.add_css_class("nyx-badge-accent");
    let insp_res_badge = gtk4::Label::new(None);
    insp_res_badge.add_css_class("nyx-badge");
    insp_res_badge.add_css_class("nyx-tabular");
    insp_badges.append(&insp_kind_badge);
    insp_badges.append(&insp_res_badge);
    insp_badges.set_visible(false);

    let insp_meta = gtk4::Label::new(None);
    insp_meta.add_css_class("nyx-caption");
    insp_meta.set_halign(gtk4::Align::Start);
    insp_meta.set_wrap(true);
    insp_meta.set_xalign(0.0);

    let insp_tags = gtk4::Label::new(None);
    insp_tags.add_css_class("nyx-caption");
    insp_tags.set_halign(gtk4::Align::Start);
    configure_ellipsize(&insp_tags, 32);

    // Per-wallpaper fit override chips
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
        .min_children_per_line(2)
        .column_spacing(4)
        .row_spacing(4)
        .homogeneous(false)
        .build();
    let item_fit_choices: [(Option<WallpaperFitMode>, &str); 6] = [
        (None, tr(loc, "跟随全局", "Global")),
        (
            Some(WallpaperFitMode::Auto),
            fit_mode_label(WallpaperFitMode::Auto, loc),
        ),
        (
            Some(WallpaperFitMode::Contain),
            fit_mode_label(WallpaperFitMode::Contain, loc),
        ),
        (
            Some(WallpaperFitMode::Cover),
            fit_mode_label(WallpaperFitMode::Cover, loc),
        ),
        (
            Some(WallpaperFitMode::Stretch),
            fit_mode_label(WallpaperFitMode::Stretch, loc),
        ),
        (
            Some(WallpaperFitMode::Center),
            fit_mode_label(WallpaperFitMode::Center, loc),
        ),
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
    let fav_btn_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    fav_btn_box.set_halign(gtk4::Align::Center);
    let fav_icon = safe_icon(Some("non-starred-symbolic"), "starred-symbolic");
    let fav_lbl = gtk4::Label::new(Some(tr(loc, "收藏", "Favorite")));
    fav_btn_box.append(&fav_icon);
    fav_btn_box.append(&fav_lbl);
    let fav_btn = gtk4::Button::builder().child(&fav_btn_box).build();
    fav_btn.add_css_class("nyx-pill-btn");
    fav_btn.set_tooltip_text(Some(tr(loc, "收藏此壁纸", "Add to favorites")));
    set_pointer(&fav_btn);

    let apply_wp_btn = gtk4::Button::with_label(tr(loc, "应用此壁纸", "Apply Wallpaper"));
    apply_wp_btn.add_css_class("nyx-action-primary");
    apply_wp_btn.set_hexpand(true);
    set_pointer(&apply_wp_btn);

    insp_btn_row.append(&fav_btn);
    insp_btn_row.append(&apply_wp_btn);

    let playlist_lbl = gtk4::Label::new(Some(tr(loc, "加入播放列表", "Add to Playlist")));
    let playlist_btn = gtk4::Button::builder().child(&playlist_lbl).build();
    playlist_btn.add_css_class("nyx-pill-btn");
    playlist_btn.set_hexpand(true);
    playlist_btn.set_tooltip_text(Some(tr(
        loc,
        "将此壁纸加入或移出轮播播放队列",
        "Add or remove this wallpaper from the playlist queue",
    )));
    set_pointer(&playlist_btn);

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
    inspector.append(&playlist_btn);
    inspector.append(&insp_status);

    let gallery_col = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    gallery_col.set_hexpand(true);

    let empty_gallery_box = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    empty_gallery_box.add_css_class("nyx-subcard");
    empty_gallery_box.set_hexpand(true);
    empty_gallery_box.set_vexpand(true);
    empty_gallery_box.set_valign(gtk4::Align::Center);
    empty_gallery_box.set_halign(gtk4::Align::Center);
    empty_gallery_box.set_margin_top(24);
    empty_gallery_box.set_margin_bottom(24);
    empty_gallery_box.set_margin_start(16);
    empty_gallery_box.set_margin_end(16);
    let empty_icon = safe_icon(Some("edit-find-symbolic"), "image-missing-symbolic");
    empty_icon.set_pixel_size(32);
    let empty_lbl = gtk4::Label::new(Some(tr(
        loc,
        "当前筛选条件没有匹配的壁纸。",
        "No wallpapers match the current filters.",
    )));
    empty_lbl.add_css_class("nyx-section-title");
    empty_lbl.set_wrap(true);
    empty_lbl.set_justify(gtk4::Justification::Center);
    let clear_filters_btn = gtk4::Button::with_label(tr(loc, "清除筛选条件", "Clear Filters"));
    clear_filters_btn.add_css_class("nyx-action-primary");
    clear_filters_btn.set_halign(gtk4::Align::Center);
    set_pointer(&clear_filters_btn);
    empty_gallery_box.append(&empty_icon);
    empty_gallery_box.append(&empty_lbl);
    empty_gallery_box.append(&clear_filters_btn);
    empty_gallery_box.set_visible(false);

    gallery_col.append(&empty_gallery_box);
    gallery_col.append(&gallery_scroll);

    let load_more_btn = gtk4::Button::with_label(tr(loc, "加载更多壁纸", "Load More Wallpapers"));
    load_more_btn.add_css_class("nyx-pill-btn");
    load_more_btn.set_visible(false);
    set_pointer(&load_more_btn);
    gallery_col.append(&load_more_btn);

    split.append(&gallery_col);
    split.append(&inspector);
    gal_body.append(&split);

    type TileWidgetMap = Rc<RefCell<HashMap<String, (gtk4::Button, gtk4::Image, gtk4::Label)>>>;
    let filtered_keys: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let tile_widgets: TileWidgetMap = Rc::new(RefCell::new(HashMap::new()));
    let tile_pics: Rc<RefCell<Vec<gtk4::Picture>>> = Rc::new(RefCell::new(Vec::new()));
    let gallery_seq = Rc::new(Cell::new(0_u64));
    let apply_busy = Rc::new(Cell::new(false));
    let insp_pic_seq = Rc::new(Cell::new(0_u64));

    let update_inspector: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let sh = shared.clone();
        let fk_ref = Rc::clone(&filtered_keys);
        let item_fit_ref = Rc::clone(&item_fit_btns);
        let insp_pic = insp_pic.clone();
        let insp_seq_ref = Rc::clone(&insp_pic_seq);
        let insp_title = insp_title.clone();
        let insp_badges = insp_badges.clone();
        let insp_kind_badge = insp_kind_badge.clone();
        let insp_res_badge = insp_res_badge.clone();
        let insp_meta = insp_meta.clone();
        let insp_tags = insp_tags.clone();
        let insp_fit_hint = insp_fit_hint.clone();
        let fav_btn = fav_btn.clone();
        let fav_icon_insp = fav_icon.clone();
        let fav_lbl_insp = fav_lbl.clone();
        let pl_btn_insp = playlist_btn.clone();
        let pl_lbl_insp = playlist_lbl.clone();
        let apply_btn = apply_wp_btn.clone();
        let apply_busy_ref = Rc::clone(&apply_busy);
        let insp_status_ref = insp_status.clone();

        Rc::new(move || {
            let req_seq = insp_seq_ref.get().wrapping_add(1);
            insp_seq_ref.set(req_seq);

            let (item_opt, idx_val, per_override, eff_disp, in_playlist) = {
                let items = sh.library_items.borrow();
                let visible_keys = fk_ref.borrow();
                let sel = sh.selected_key.borrow().clone();
                let found = sel.as_deref().and_then(|k| {
                    items.iter().enumerate().find(|(_, it)| {
                        (it.canonical_key == k || it.media_path.to_string_lossy() == k)
                            && visible_keys.iter().any(|vk| vk == &it.canonical_key)
                    })
                });
                if let Some((idx, it)) = found {
                    let g = sh.wp_state.borrow();
                    (
                        Some(it.clone()),
                        idx,
                        g.per_wallpaper_alignment(&it.canonical_key),
                        g.effective_display_for(Some(&it.canonical_key)),
                        g.is_in_playlist(&it.canonical_key),
                    )
                } else {
                    (
                        None,
                        0,
                        None,
                        Default::default(),
                        false,
                    )
                }
            };

            let Some(item) = item_opt else {
                let visible_empty = fk_ref.borrow().is_empty();
                insp_pic.set_paintable(gdk4::Paintable::NONE);
                insp_pic.set_visible(false);
                insp_badges.set_visible(false);
                insp_title.set_text(if visible_empty {
                    tr(loc, "暂无匹配壁纸", "No Matching Wallpapers")
                } else {
                    tr(loc, "未选择壁纸", "No Wallpaper Selected")
                });
                insp_title.set_tooltip_text(None);
                insp_meta.set_text("");
                insp_tags.set_text("");
                insp_fit_hint.set_text("");
                apply_btn.set_sensitive(false);
                fav_btn.set_sensitive(false);
                pl_btn_insp.set_sensitive(false);
                sh.notify_selection_changed();
                return;
            };

            insp_pic.set_visible(true);
            insp_badges.set_visible(true);
            apply_btn.set_sensitive(!apply_busy_ref.get());
            fav_btn.set_sensitive(true);
            pl_btn_insp.set_sensitive(true);

            let display_title = localize_wallpaper_title(&item, idx_val, loc);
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

            for (opt, btn) in item_fit_ref.borrow().iter() {
                set_pill_active(btn, *opt == per_override);
            }
            let effective = resolve_effective_fit_mode(
                eff_disp.fit_mode(),
                item.dimensions,
                sh.primary_out_dims,
            );
            insp_pic.set_content_fit(match effective {
                WallpaperFitMode::Cover => gtk4::ContentFit::Cover,
                WallpaperFitMode::Stretch => gtk4::ContentFit::Fill,
                WallpaperFitMode::Contain | WallpaperFitMode::Center | WallpaperFitMode::Auto => {
                    gtk4::ContentFit::Contain
                }
            });
            insp_fit_hint.set_text(&format_inspector_fit_hint(
                eff_disp.fit_mode(),
                effective,
                loc,
            ));

            sync_favorite_button(&fav_btn, &fav_icon_insp, &fav_lbl_insp, item.favorite, loc);
            sync_playlist_button(&pl_btn_insp, &pl_lbl_insp, in_playlist, loc);
            if matches!(item.kind, WallpaperKind::Scene | WallpaperKind::Web) && !lwe_installed {
                insp_status_ref.set_text(tr(
                    loc,
                    "当前创意工坊动态场景将以高清静态预览图展示。",
                    "This Workshop scene displays via static preview fallback.",
                ));
            }

            if let Some(preview) = item.effective_preview_image().map(PathBuf::from) {
                load_thumbnail_async(
                    &rt,
                    &insp_pic,
                    preview,
                    640,
                    360,
                    Some((Rc::clone(&insp_seq_ref), req_seq)),
                    Some(&sh.thumb_cache),
                );
            } else {
                insp_pic.set_paintable(gdk4::Paintable::NONE);
            }

            sh.notify_selection_changed();
        })
    };

    let rebuild_gallery: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let sh = shared.clone();
        let fk_ref = Rc::clone(&filtered_keys);
        let tw_ref = Rc::clone(&tile_widgets);
        let pics_ref = Rc::clone(&tile_pics);
        let g_seq_ref = Rc::clone(&gallery_seq);
        let chip_ref = Rc::clone(&active_chip);
        let limit_ref = Rc::clone(&visible_limit);
        let search_w = search_entry.clone();
        let flow_w = flow.clone();
        let scroll_w = gallery_scroll.clone();
        let empty_w = empty_gallery_box;
        let empty_lbl_w = empty_lbl;
        let more_btn = load_more_btn.clone();
        let upd_insp = Rc::clone(&update_inspector);

        Rc::new(move || {
            for old_pic in pics_ref.borrow_mut().drain(..) {
                old_pic.set_paintable(gdk4::Paintable::NONE);
            }
            while let Some(child) = flow_w.first_child() {
                flow_w.remove(&child);
            }
            tw_ref.borrow_mut().clear();
            let g_seq = g_seq_ref.get().wrapping_add(1);
            g_seq_ref.set(g_seq);

            let chip = chip_ref.get();
            let filter = WallpaperLibraryFilter {
                kind: match chip {
                    FilterChip::All
                    | FilterChip::LocalOnly
                    | FilterChip::WorkshopOnly
                    | FilterChip::Scene
                    | FilterChip::FavoritesOnly
                    | FilterChip::PlaylistOnly => None,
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

            let items_guard = sh.library_items.borrow();
            let st_guard = sh.wp_state.borrow();
            let local_total = items_guard
                .iter()
                .filter(|i| i.source == WallpaperSource::Local)
                .count();
            let mut filtered =
                filter_wallpaper_items(&items_guard, &filter, &st_guard.rating_filter);
            if chip == FilterChip::Scene {
                filtered.retain(|i| matches!(i.kind, WallpaperKind::Scene | WallpaperKind::Web));
            }
            if chip == FilterChip::PlaylistOnly {
                filtered.retain(|i| st_guard.is_in_playlist(&i.canonical_key));
            }
            if chip == FilterChip::All {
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

            sh.hero_badge.set_text(&match loc {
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

            *fk_ref.borrow_mut() = filtered.iter().map(|i| i.canonical_key.clone()).collect();
            let sel_visible = sh.selected_key.borrow().as_deref().is_some_and(|k| {
                filtered
                    .iter()
                    .any(|i| i.canonical_key == k || i.media_path.to_string_lossy() == k)
            });
            if !sel_visible {
                *sh.selected_key.borrow_mut() =
                    filtered.first().map(|first| first.canonical_key.clone());
            }

            let cur_sel = sh.selected_key.borrow().clone();
            let total_matched = filtered.len();
            if total_matched == 0 {
                if chip == FilterChip::PlaylistOnly
                    && st_guard.playlist.items.is_empty()
                    && search_w.text().trim().is_empty()
                {
                    empty_lbl_w.set_text(tr(
                        loc,
                        "播放列表当前为空，可在壁纸详情中点击“加入播放列表”。",
                        "The rotation playlist is empty. Select any wallpaper to add it to the queue.",
                    ));
                } else {
                    empty_lbl_w.set_text(tr(
                        loc,
                        "当前筛选条件没有匹配的壁纸。",
                        "No wallpapers match the current filters.",
                    ));
                }
            }
            empty_w.set_visible(total_matched == 0);
            scroll_w.set_visible(total_matched > 0);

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

            let cur_applied = sh.active_applied_key.borrow().clone();
            let tile_ctx = GalleryTileContext {
                runtime: &rt,
                locale: loc,
                seq_guard: Some((Rc::clone(&g_seq_ref), g_seq)),
                thumb_cache: Some(&sh.thumb_cache),
            };
            for (idx, item) in filtered.into_iter().take(cur_limit).enumerate() {
                let is_sel = cur_sel
                    .as_deref()
                    .is_some_and(|k| k == item.canonical_key || k == item.media_path.to_string_lossy());
                let is_applied = cur_applied
                    .as_deref()
                    .is_some_and(|k| k == item.canonical_key || k == item.media_path.to_string_lossy());
                let (tile, pic, fav_icon, active_badge) =
                    build_gallery_tile(&tile_ctx, item, idx, is_sel, is_applied);
                pics_ref.borrow_mut().push(pic);
                let key = item.canonical_key.clone();
                let sel_c = Rc::clone(&sh.selected_key);
                let tw_c = Rc::clone(&tw_ref);
                let upd_c = Rc::clone(&upd_insp);

                tile.connect_clicked(move |_| {
                    *sel_c.borrow_mut() = Some(key.clone());
                    for (k, (b, _, _)) in tw_c.borrow().iter() {
                        if k == &key {
                            b.add_css_class("selected");
                        } else {
                            b.remove_css_class("selected");
                        }
                    }
                    upd_c();
                });

                flow_w.insert(&tile, -1);
                tw_ref
                    .borrow_mut()
                    .insert(item.canonical_key.clone(), (tile, fav_icon, active_badge));
            }

            drop(st_guard);
            drop(items_guard);
            upd_insp();
        })
    };

    rebuild_gallery();

    // Register gallery refresh hook so Subtab 3 / Subtab 4 edits synchronize cleanly.
    {
        let sh = shared.clone();
        let chip_ref = Rc::clone(&active_chip);
        let reb = Rc::clone(&rebuild_gallery);
        let fk_ref = Rc::clone(&filtered_keys);
        let tw_ref = Rc::clone(&tile_widgets);
        let pl_btn_c = playlist_btn.clone();
        let pl_lbl_c = playlist_lbl.clone();

        shared.set_gallery_refresh_hook(Rc::new(move || {
            if chip_ref.get() == FilterChip::PlaylistOnly {
                reb();
                return;
            }
            let (sel_in_pl, applied_key) = {
                let sel = sh.selected_key.borrow().clone();
                let in_pl = sel
                    .as_deref()
                    .is_some_and(|k| sh.wp_state.borrow().is_in_playlist(k));
                let app = sh.active_applied_key.borrow().clone();
                (in_pl, app)
            };
            if !fk_ref.borrow().is_empty() {
                sync_playlist_button(&pl_btn_c, &pl_lbl_c, sel_in_pl, loc);
            }
            for (k, (tile_b, _, badge_lbl)) in tw_ref.borrow().iter() {
                let is_cur = applied_key.as_deref() == Some(k.as_str());
                badge_lbl.set_visible(is_cur);
                if is_cur {
                    tile_b.add_css_class("active");
                } else {
                    tile_b.remove_css_class("active");
                }
            }
        }));
    }

    // Shared safe async library rescan helper
    let trigger_rescan: Rc<dyn Fn(Option<String>)> = {
        let rt = runtime.clone();
        let sh = shared.clone();
        let reb = Rc::clone(&rebuild_gallery);
        let status_lbl = insp_status.clone();
        let rescan_w = rescan_btn.clone();
        let backend_badge_r = backend_badge.clone();
        let coord_c = coord.clone();
        Rc::new(move |select_after: Option<String>| {
            let snap = sh.wp_state.borrow().clone();
            let sh_done = sh.clone();
            let reb_c = Rc::clone(&reb);
            let status_c = status_lbl.clone();
            let btn_done = rescan_w.clone();
            let badge_done = backend_badge_r.clone();
            let coord_done = coord_c.clone();
            rescan_w.set_sensitive(false);
            status_lbl.set_text(tr(loc, "正在扫描壁纸目录…", "Scanning wallpaper library..."));
            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(move || scan_wallpaper_library(&snap, &[]))
                        .await
                        .ok()
                },
                move |res| {
                    btn_done.set_sensitive(true);
                    let Some(scanned) = res else {
                        let err_msg = tr(
                            loc,
                            "壁纸库扫描失败，请稍后重试。",
                            "Wallpaper library scan failed.",
                        );
                        status_c.set_text(err_msg);
                        coord_done.toast(err_msg);
                        return;
                    };
                    let local_n = scanned
                        .items
                        .iter()
                        .filter(|i| i.source == WallpaperSource::Local)
                        .count();
                    let total_n = scanned.items.len();
                    let (b_kind, b_txt, b_tip) =
                        format_wallpaper_backend_badge(scanned.backends, loc);
                    set_badge_state(&badge_done, b_kind, b_txt);
                    badge_done.set_tooltip_text(Some(b_tip));
                    *sh_done.library_items.borrow_mut() = scanned.items;
                    if let Some(k) = select_after {
                        *sh_done.selected_key.borrow_mut() = Some(k);
                    }
                    reb_c();
                    sh_done.notify_playlist_changed();
                    sh_done.trigger_outputs_refresh();
                    let msg = match loc {
                        UiLocale::ZhCn => {
                            format!("扫描完成：共 {total_n} 项（本地 {local_n} 项）。")
                        }
                        UiLocale::EnUs => {
                            format!("Scan complete: {total_n} items ({local_n} local).")
                        }
                    };
                    status_c.set_text(&msg);
                    coord_done.toast(&msg);
                },
            );
        })
    };

    // Wire Workshop age-rating filter toggles
    let persist_rating_filter: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let sh = shared.clone();
        let limit_ref = Rc::clone(&visible_limit);
        let reb = Rc::clone(&rebuild_gallery);
        Rc::new(move || {
            limit_ref.set(72);
            reb();
            if rt.read_only_mode {
                return;
            }
            let rf = sh.wp_state.borrow().rating_filter.clone();
            let ctrl = Arc::clone(&rt.wallpaper_ctrl);
            rt.tokio_rt.spawn(async move {
                let mut g = ctrl.lock().await;
                g.state_mut().rating_filter = rf;
                if let Err(err) = g.save_state() {
                    tracing::warn!(%err, "failed saving wallpaper rating filter");
                }
            });
        })
    };
    {
        let st_ref = Rc::clone(&shared.wp_state);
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
        let st_ref = Rc::clone(&shared.wp_state);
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
        let st_ref = Rc::clone(&shared.wp_state);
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

    // Wire `Import Local Wallpaper`
    {
        let rt = runtime.clone();
        let sh = shared.clone();
        let chip_ref = Rc::clone(&active_chip);
        let all_c = Rc::clone(&chip_buttons);
        let reb = Rc::clone(&rebuild_gallery);
        let status_lbl = insp_status.clone();
        let coord_outer = coord.clone();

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
            let sh_c = sh.clone();
            let chip_c = Rc::clone(&chip_ref);
            let all_chips = Rc::clone(&all_c);
            let reb_c = Rc::clone(&reb);
            let status_c = status_lbl.clone();
            let import_btn_w = btn.clone();
            let coord_c = coord_outer.clone();

            dialog.open(parent_win.as_ref(), gio::Cancellable::NONE, move |res| {
                let Ok(file) = res else {
                    return;
                };
                let Some(src_path) = file.path() else {
                    return;
                };
                if rt_c.read_only_mode {
                    let msg = tr(
                        loc,
                        "预览模式：已跳过文件导入。",
                        "Preview mode: skipped file import.",
                    );
                    status_c.set_text(msg);
                    coord_c.toast(msg);
                    return;
                }
                import_btn_w.set_sensitive(false);
                status_c.set_text(tr(
                    loc,
                    "正在校验哈希并导入本地壁纸…",
                    "Hashing and importing local wallpaper...",
                ));
                let rt_bg = rt_c.clone();
                let st_snap = sh_c.wp_state.borrow().clone();
                let sh_done = sh_c.clone();
                let chip_done = Rc::clone(&chip_c);
                let chips_done = Rc::clone(&all_chips);
                let reb_done = Rc::clone(&reb_c);
                let status_done = status_c.clone();
                let btn_done = import_btn_w.clone();
                let coord_done = coord_c.clone();
                let sock = rt_c.socket_path.clone();
                let ctrl = Arc::clone(&rt_c.wallpaper_ctrl);

                rt_bg.spawn_on_main(
                    async move {
                        let imported = tokio::task::spawn_blocking(move || {
                            let (dest_path, newly_copied) =
                                import_file_to_local_wallpapers_dir(&src_path)
                                    .map_err(|e| e.to_string())?;
                            let item = describe_standalone_media_file(&dest_path, &st_snap)
                                .ok_or_else(|| "unsupported wallpaper media format".to_string())?;
                            Ok::<_, String>((dest_path, newly_copied, item))
                        })
                        .await
                        .map_err(|e| e.to_string())??;
                        let (dest_path, newly_copied, item) = imported;
                        let fixed_root = default_local_wallpapers_dir().display().to_string();
                        {
                            let mut g = ctrl.lock().await;
                            g.state_mut().roots = vec![fixed_root];
                            let _ = g.save_state();
                        }
                        let ipc_resp = tokio::time::timeout(
                            Duration::from_millis(1200),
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
                        Ok::<_, String>((item, newly_copied, ipc_resp))
                    },
                    move |outcome| {
                        btn_done.set_sensitive(true);
                        let Ok((item, newly_copied, resp)) = outcome else {
                            let err = outcome.err().unwrap_or_default();
                            let msg = match loc {
                                UiLocale::ZhCn => format!("导入失败：{err}"),
                                UiLocale::EnUs => format!("Import failed: {err}"),
                            };
                            status_done.set_text(&msg);
                            coord_done.toast(&msg);
                            return;
                        };
                        let key = item.canonical_key.clone();
                        sh_done.wp_state.borrow_mut().roots =
                            vec![default_local_wallpapers_dir().display().to_string()];
                        {
                            let mut list = sh_done.library_items.borrow_mut();
                            if !list.iter().any(|it| it.canonical_key == key) {
                                list.insert(0, item);
                            }
                        }
                        *sh_done.selected_key.borrow_mut() = Some(key);
                        chip_done.set(FilterChip::LocalOnly);
                        for (c, b) in chips_done.borrow().iter() {
                            set_pill_active(b, *c == FilterChip::LocalOnly);
                        }
                        reb_done();
                        sh_done.trigger_outputs_refresh();
                        let msg = match (newly_copied, resp, loc) {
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
                        };
                        status_done.set_text(msg);
                        coord_done.toast(msg);
                    },
                );
            });
        });
    }

    // Wire `Open Folder`
    {
        let ro = runtime.read_only_mode;
        let rt_dir = runtime.clone();
        let coord_dir = coord.clone();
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
            let st_done = status_lbl.clone();
            coord_dir.spawn_scoped(
                &rt_dir,
                async move {
                    let dir_mk = dir.clone();
                    tokio::task::spawn_blocking(move || std::fs::create_dir_all(&dir_mk))
                        .await
                        .map_err(|e| e.to_string())
                        .and_then(|r| r.map_err(|e| e.to_string()))?;
                    Ok::<std::path::PathBuf, String>(dir)
                },
                move |res| match res {
                    Ok(dir_ok) => {
                        let Ok(uri) = glib::filename_to_uri(&dir_ok, None) else {
                            st_done.set_text(tr(
                                loc,
                                "无法构建本地壁纸目录 URI。",
                                "Could not build local wallpaper folder URI.",
                            ));
                            return;
                        };
                        if let Err(err) = gio::AppInfo::launch_default_for_uri(
                            &uri,
                            None::<&gio::AppLaunchContext>,
                        ) {
                            tracing::warn!(%err, "launch_default_for_uri failed for wallpapers dir");
                            st_done.set_text(tr(
                                loc,
                                "无法启动文件管理器打开本地壁纸目录。",
                                "Could not launch file manager for local wallpaper folder.",
                            ));
                        }
                    }
                    Err(err) => {
                        tracing::warn!(%err, "failed creating local wallpapers directory");
                        let msg = match loc {
                            UiLocale::ZhCn => format!("无法创建本地壁纸目录：{err}"),
                            UiLocale::EnUs => {
                                format!("Could not create local wallpaper folder: {err}")
                            }
                        };
                        st_done.set_text(&msg);
                    }
                },
            );
        });
    }

    // Wire `Rescan` and `Remove Duplicates…`
    {
        let rescan_fn = Rc::clone(&trigger_rescan);
        rescan_btn.connect_clicked(move |_| rescan_fn(None));
    }
    {
        let rt = runtime.clone();
        let rescan_fn = Rc::clone(&trigger_rescan);
        let status_lbl = insp_status.clone();
        let coord_c = coord.clone();
        dedupe_btn.connect_clicked(move |btn| {
            if rt.read_only_mode {
                let msg = tr(
                    loc,
                    "预览模式：已跳过磁盘查重清理。",
                    "Preview mode: skipped duplicate removal.",
                );
                status_lbl.set_text(msg);
                coord_c.toast(msg);
                return;
            }
            btn.set_sensitive(false);
            let btn_done = btn.clone();
            let rt_c = rt.clone();
            let rescan_c = Rc::clone(&rescan_fn);
            let status_c = status_lbl.clone();
            let coord_done = coord_c.clone();
            rt.spawn_on_main(
                async move {
                    tokio::task::spawn_blocking(|| {
                        find_local_wallpaper_duplicates(&default_local_wallpapers_dir())
                            .unwrap_or_default()
                    })
                    .await
                    .unwrap_or_default()
                },
                move |dups| {
                    btn_done.set_sensitive(true);
                    if dups.is_empty() {
                        let msg = tr(
                            loc,
                            "本地壁纸目录未发现内容重复的文件。",
                            "No duplicate local wallpapers found.",
                        );
                        status_c.set_text(msg);
                        coord_done.toast(msg);
                        return;
                    }
                    let count = dups.len();
                    let total_bytes: u64 = dups.iter().map(|(_, sz)| *sz).sum();
                    let size_str = format_bytes_compact(total_bytes);
                    let heading = match loc {
                        UiLocale::ZhCn => format!("将 {count} 个重复壁纸移至回收站？"),
                        UiLocale::EnUs => format!("Move {count} Duplicate Wallpapers to Trash?"),
                    };
                    let body = match loc {
                        UiLocale::ZhCn => {
                            format!("检测到 {count} 个完全相同的本地重复文件（共占用 {size_str}），清理后各组仍保留一份原文件。文件将移入回收站而非永久删除。")
                        }
                        UiLocale::EnUs => {
                            format!("Found {count} byte-identical duplicate files ({size_str} total). One original copy of each file will be kept, and duplicates will be moved to Trash.")
                        }
                    };
                    let accept = tr(loc, "移至回收站", "Move to Trash");
                    let btn_confirm = btn_done.clone();
                    let rt_del = rt_c.clone();
                    let rescan_del = Rc::clone(&rescan_c);
                    let status_del = status_c.clone();
                    let coord_del = coord_done.clone();
                    confirm_destructive(Some(&btn_done), &heading, &body, accept, move || {
                        btn_confirm.set_sensitive(false);
                        let paths: Vec<PathBuf> = dups.into_iter().map(|(p, _)| p).collect();
                        let btn_fin = btn_confirm.clone();
                        let rescan_fin = Rc::clone(&rescan_del);
                        let status_fin = status_del.clone();
                        let coord_fin = coord_del.clone();
                        rt_del.spawn_on_main(
                            async move {
                                tokio::task::spawn_blocking(move || {
                                    let mut trashed = 0_usize;
                                    let mut failed = 0_usize;
                                    for path in paths {
                                        if gio::File::for_path(&path)
                                            .trash(gio::Cancellable::NONE)
                                            .is_ok()
                                        {
                                            trashed += 1;
                                        } else {
                                            failed += 1;
                                        }
                                    }
                                    (trashed, failed)
                                })
                                .await
                                .unwrap_or((0, 0))
                            },
                            move |(trashed, failed)| {
                                btn_fin.set_sensitive(true);
                                let msg = match (loc, failed) {
                                    (UiLocale::ZhCn, 0) => {
                                        format!("已将 {trashed} 个重复壁纸移入回收站。")
                                    }
                                    (UiLocale::ZhCn, f) => {
                                        format!("已移入回收站 {trashed} 个文件，另有 {f} 个移动失败。")
                                    }
                                    (UiLocale::EnUs, 0) => {
                                        format!("Moved {trashed} duplicate wallpaper(s) to Trash.")
                                    }
                                    (UiLocale::EnUs, f) => {
                                        format!("Trashed {trashed} file(s); {f} failed.")
                                    }
                                };
                                status_fin.set_text(&msg);
                                coord_fin.toast(&msg);
                                rescan_fin(None);
                            },
                        );
                    });
                },
            );
        });
    }

    // Wire `Clear Filters` button
    {
        let chip_ref = Rc::clone(&active_chip);
        let limit_ref = Rc::clone(&visible_limit);
        let all_c = Rc::clone(&chip_buttons);
        let st_ref = Rc::clone(&shared.wp_state);
        let search_w = search_entry.clone();
        let rf_e = rf_everyone_btn;
        let rf_q = rf_question_btn;
        let rf_m = rf_mature_btn;
        let save_rf = Rc::clone(&persist_rating_filter);
        clear_filters_btn.connect_clicked(move |_| {
            chip_ref.set(FilterChip::All);
            limit_ref.set(72);
            for (c, b) in all_c.borrow().iter() {
                set_pill_active(b, *c == FilterChip::All);
            }
            {
                let mut g = st_ref.borrow_mut();
                g.rating_filter.everyone = true;
                g.rating_filter.questionable = true;
                g.rating_filter.mature = true;
            }
            set_pill_active(&rf_e, true);
            set_pill_active(&rf_q, true);
            set_pill_active(&rf_m, true);
            search_w.set_text("");
            save_rf();
        });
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
        let search_seq = Rc::new(Cell::new(0_u64));
        search_entry.connect_search_changed(move |_| {
            limit_ref.set(72);
            let seq = search_seq.get().wrapping_add(1);
            search_seq.set(seq);
            let seq_check = Rc::clone(&search_seq);
            let reb_c = Rc::clone(&reb);
            glib::timeout_add_local_once(Duration::from_millis(180), move || {
                if seq_check.get() == seq {
                    reb_c();
                }
            });
        });
    }

    // Wire Per-Wallpaper Alignment Override chips in Inspector
    for (mode_opt, btn) in item_fit_btns.borrow().iter() {
        let target_opt = *mode_opt;
        let rt = runtime.clone();
        let sh = shared.clone();
        let upd = Rc::clone(&update_inspector);
        btn.connect_clicked(move |_| {
            let Some(key) = sh.selected_key.borrow().clone() else {
                return;
            };
            let props_snap = {
                let mut g = sh.wp_state.borrow_mut();
                g.set_per_wallpaper_alignment(&key, target_opt);
                g.extra.get("wallpaper_properties").cloned()
            };
            upd();
            if rt.read_only_mode {
                return;
            }
            let ctrl = Arc::clone(&rt.wallpaper_ctrl);
            let sock = rt.socket_path.clone();
            rt.tokio_rt.spawn(async move {
                {
                    let mut guard = ctrl.lock().await;
                    if let Some(props) = props_snap {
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
        });
    }

    // Wire Favorite Toggle
    {
        let rt = runtime.clone();
        let sh = shared.clone();
        let tw_ref = Rc::clone(&tile_widgets);
        let chip_ref = Rc::clone(&active_chip);
        let reb = Rc::clone(&rebuild_gallery);
        let fav_icon_c = fav_icon;
        let fav_lbl_c = fav_lbl;

        fav_btn.connect_clicked(move |btn| {
            let Some(key) = sh.selected_key.borrow().clone() else {
                return;
            };
            let now_fav = sh.wp_state.borrow_mut().toggle_favorite(&key);
            if let Some(it) = sh
                .library_items
                .borrow_mut()
                .iter_mut()
                .find(|i| i.canonical_key == key)
            {
                it.favorite = now_fav;
            }
            if !rt.read_only_mode {
                let favs = sh.wp_state.borrow().favorites.clone();
                let ctrl = Arc::clone(&rt.wallpaper_ctrl);
                rt.tokio_rt.spawn(async move {
                    let mut guard = ctrl.lock().await;
                    guard.state_mut().favorites = favs;
                    let _ = guard.save_state();
                });
            }
            sync_favorite_button(btn, &fav_icon_c, &fav_lbl_c, now_fav, loc);
            if chip_ref.get() == FilterChip::FavoritesOnly && !now_fav {
                reb();
            } else if let Some((_, star_img, _)) = tw_ref.borrow().get(&key) {
                star_img.set_visible(now_fav);
            }
        });
    }

    // Wire Playlist Membership Toggle
    {
        let rt = runtime.clone();
        let sh = shared.clone();
        let chip_ref = Rc::clone(&active_chip);
        let reb = Rc::clone(&rebuild_gallery);
        let pl_lbl_c = playlist_lbl;

        playlist_btn.connect_clicked(move |btn| {
            let Some(key) = sh.selected_key.borrow().clone() else {
                return;
            };
            let kind = sh
                .library_items
                .borrow()
                .iter()
                .find(|i| i.canonical_key == key)
                .map_or(WallpaperKind::Image, |i| i.kind);
            let mode = if kind == WallpaperKind::Image {
                "preview"
            } else {
                "live"
            };
            let (now_in, items_snap) = {
                let mut g = sh.wp_state.borrow_mut();
                let in_list = g.toggle_playlist_item(&key, mode);
                (in_list, g.playlist.items.clone())
            };
            sync_playlist_button(btn, &pl_lbl_c, now_in, loc);
            if !rt.read_only_mode {
                let ctrl = Arc::clone(&rt.wallpaper_ctrl);
                let sock = rt.socket_path.clone();
                rt.tokio_rt.spawn(async move {
                    let mut guard = ctrl.lock().await;
                    guard.state_mut().playlist.items = items_snap;
                    let _ = guard.save_state();
                    drop(guard);
                    let _ = tokio::time::timeout(
                        Duration::from_millis(500),
                        selandia_ipc::IpcClient::send_oneshot(
                            &sock,
                            selandia_ipc::DaemonRequest::WallpaperReloadDisplay,
                        ),
                    )
                    .await;
                });
            }
            sh.notify_playlist_changed();
            if chip_ref.get() == FilterChip::PlaylistOnly && !now_in {
                reb();
            }
        });
    }

    // Wire Apply Wallpaper button
    {
        let rt = runtime.clone();
        let sh = shared.clone();
        let fk_ref = Rc::clone(&filtered_keys);
        let apply_busy_ref = Rc::clone(&apply_busy);
        let status_lbl = insp_status.clone();
        let coord_c = coord.clone();
        let tw_apply = Rc::clone(&tile_widgets);

        apply_wp_btn.connect_clicked(move |btn| {
            let item_opt = {
                let items = sh.library_items.borrow();
                let visible = fk_ref.borrow();
                let sel = sh.selected_key.borrow().clone();
                sel.as_deref()
                    .and_then(|k| {
                        items.iter().find(|i| {
                            (i.canonical_key == k || i.media_path.to_string_lossy() == k)
                                && visible.iter().any(|vk| vk == &i.canonical_key)
                        })
                    })
                    .cloned()
            };
            let Some(item) = item_opt else {
                return;
            };
            if rt.read_only_mode {
                let msg = tr(
                    loc,
                    "预览模式：已验证壁纸参数。",
                    "Preview mode: parameters verified.",
                );
                status_lbl.set_text(msg);
                coord_c.toast(msg);
                return;
            }

            apply_busy_ref.set(true);
            btn.set_sensitive(false);
            let ipc_path = item.canonical_key.clone();
            let applied_key_done = item.canonical_key.clone();
            let kind = item.kind;
            let sock = rt.socket_path.clone();
            let ctrl = Arc::clone(&rt.wallpaper_ctrl);
            let status_done = status_lbl.clone();
            let btn_done = btn.clone();
            let busy_done = Rc::clone(&apply_busy_ref);
            let coord_done = coord_c.clone();
            let sh_done = sh.clone();
            let tw_done = Rc::clone(&tw_apply);
            let preview_fallback = item
                .effective_preview_image()
                .map(|p| p.display().to_string());

            rt.spawn_on_main(
                async move {
                    let resp = tokio::time::timeout(
                        Duration::from_millis(1200),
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
                    let sel_entry = selandia_sys::WallpaperSelectionEntry {
                        path: ipc_path.clone(),
                        mode: if kind == WallpaperKind::Image {
                            "preview".to_string()
                        } else {
                            "live".to_string()
                        },
                        fallback: preview_fallback,
                    };
                    if resp.is_none() {
                        let mut guard = ctrl.lock().await;
                        guard.state_mut().selection = Some(sel_entry.clone());
                        if let Err(err) = guard.save_state() {
                            tracing::warn!(%err, "failed saving fallback wallpaper selection");
                        }
                    }
                    (resp, sel_entry)
                },
                move |(resp, sel_entry)| {
                    busy_done.set(false);
                    btn_done.set_sensitive(true);
                    let is_err = matches!(resp, Some(DaemonResponse::Error { .. }));
                    if !is_err {
                        *sh_done.active_applied_key.borrow_mut() = Some(applied_key_done.clone());
                        sh_done.wp_state.borrow_mut().selection = Some(sel_entry);
                        for (k, (tile_b, _, badge_lbl)) in tw_done.borrow().iter() {
                            let is_cur = k == &applied_key_done;
                            badge_lbl.set_visible(is_cur);
                            if is_cur {
                                tile_b.add_css_class("active");
                            } else {
                                tile_b.remove_css_class("active");
                            }
                        }
                        sh_done.trigger_outputs_refresh();
                    }
                    let msg: String = match (resp, kind) {
                        (Some(DaemonResponse::Ack { .. }), WallpaperKind::Image) => tr(
                            loc,
                            "已应用高清静态壁纸。",
                            "Static wallpaper applied.",
                        )
                        .to_string(),
                        (Some(DaemonResponse::Ack { .. }), WallpaperKind::Video) => {
                            if backends.selandia_wallpaperd {
                                tr(
                                    loc,
                                    "已交由 selandia-wallpaperd 硬件加速播放视频壁纸。",
                                    "Video wallpaper started via selandia-wallpaperd GPU daemon.",
                                )
                            } else {
                                tr(
                                    loc,
                                    "已交由桌面守护进程播放视频壁纸。",
                                    "Video wallpaper started via shell daemon.",
                                )
                            }
                            .to_string()
                        }
                        (Some(DaemonResponse::Ack { .. }), _) => {
                            if lwe_installed {
                                tr(
                                    loc,
                                    "已交由桌面守护进程加载动态场景。",
                                    "Dynamic scene started via shell daemon.",
                                )
                            } else {
                                tr(
                                    loc,
                                    "已应用该创意工坊场景的高清静态预览图。",
                                    "Applied static preview fallback for this Workshop scene.",
                                )
                            }
                            .to_string()
                        }
                        (Some(DaemonResponse::Error { message, .. }), _) => message,
                        _ => tr(
                            loc,
                            "已保存壁纸选择，将在守护进程启动后生效。",
                            "Selection saved; will activate once shell daemon starts.",
                        )
                        .to_string(),
                    };
                    status_done.set_text(&msg);
                    coord_done.toast(&msg);
                },
            );
        });
    }

    // Wire Next Wallpaper (Cycle)
    {
        let rt = runtime.clone();
        let status_lbl = insp_status;
        let coord_c = coord.clone();
        cycle_btn.connect_clicked(move |btn| {
            if rt.read_only_mode {
                let msg = tr(
                    loc,
                    "预览模式：已跳过壁纸切换。",
                    "Preview mode: skipped cycling wallpaper.",
                );
                status_lbl.set_text(msg);
                coord_c.toast(msg);
                return;
            }
            btn.set_sensitive(false);
            let sock = rt.socket_path.clone();
            let btn_done = btn.clone();
            let status_done = status_lbl.clone();
            let coord_done = coord_c.clone();
            rt.spawn_on_main(
                async move {
                    tokio::time::timeout(
                        Duration::from_millis(1200),
                        IpcClient::send_oneshot(&sock, DaemonRequest::WallpaperCycle),
                    )
                    .await
                    .map_err(|_| {
                        tr(loc, "桌面守护进程响应超时。", "Shell daemon timed out.").to_string()
                    })
                    .and_then(|r| r.map_err(|e| e.to_string()))
                },
                move |res| {
                    btn_done.set_sensitive(true);
                    let msg = match res {
                        Ok(DaemonResponse::Error { message, .. }) => message,
                        Ok(_) => {
                            tr(loc, "已切换至下一张壁纸。", "Switched to next wallpaper.")
                                .to_string()
                        }
                        Err(err) => match loc {
                            UiLocale::ZhCn => format!("切换壁纸失败：{err}"),
                            UiLocale::EnUs => format!("Failed to cycle wallpaper: {err}"),
                        },
                    };
                    status_done.set_text(&msg);
                    coord_done.toast(&msg);
                },
            );
        });
    }

    gal_card
}

fn format_inspector_fit_hint(
    requested: WallpaperFitMode,
    effective: WallpaperFitMode,
    loc: UiLocale,
) -> String {
    match (requested, effective, loc) {
        (WallpaperFitMode::Auto, WallpaperFitMode::Contain, UiLocale::ZhCn) => format!(
            "当前生效：{} → {}（防止比例差异裁切）",
            fit_mode_label(WallpaperFitMode::Auto, loc),
            fit_mode_label(WallpaperFitMode::Contain, loc)
        ),
        (WallpaperFitMode::Auto, WallpaperFitMode::Cover, UiLocale::ZhCn) => format!(
            "当前生效：{} → {}（比例匹配）",
            fit_mode_label(WallpaperFitMode::Auto, loc),
            fit_mode_label(WallpaperFitMode::Cover, loc)
        ),
        (WallpaperFitMode::Auto, WallpaperFitMode::Contain, UiLocale::EnUs) => format!(
            "Active: {} → {} (prevents cropping)",
            fit_mode_label(WallpaperFitMode::Auto, loc),
            fit_mode_label(WallpaperFitMode::Contain, loc)
        ),
        (WallpaperFitMode::Auto, WallpaperFitMode::Cover, UiLocale::EnUs) => format!(
            "Active: {} → {} (aspect matched)",
            fit_mode_label(WallpaperFitMode::Auto, loc),
            fit_mode_label(WallpaperFitMode::Cover, loc)
        ),
        (_, m, UiLocale::ZhCn) => match m {
            WallpaperFitMode::Cover => format!(
                "当前生效：{}（可调位置滑块防切头）",
                fit_mode_label(m, loc)
            ),
            WallpaperFitMode::Contain => format!("当前生效：{}（零裁切）", fit_mode_label(m, loc)),
            WallpaperFitMode::Center => {
                format!("当前生效：{}（大图自动缩小）", fit_mode_label(m, loc))
            }
            _ => format!("当前生效：{}", fit_mode_label(m, loc)),
        },
        (_, m, UiLocale::EnUs) => match m {
            WallpaperFitMode::Cover => format!(
                "Active: {} (use alignment sliders to frame)",
                fit_mode_label(m, loc)
            ),
            WallpaperFitMode::Contain => format!("Active: {} (zero crop)", fit_mode_label(m, loc)),
            _ => format!("Active: {}", fit_mode_label(m, loc)),
        },
    }
}

fn build_gallery_tile(
    ctx: &GalleryTileContext<'_>,
    item: &WallpaperItem,
    idx: usize,
    is_selected: bool,
    is_applied: bool,
) -> (gtk4::Button, gtk4::Picture, gtk4::Image, gtk4::Label) {
    let locale = ctx.locale;
    let btn = gtk4::Button::new();
    btn.add_css_class("nyx-wallpaper-tile");
    if is_applied {
        btn.add_css_class("active");
    }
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
    configure_ellipsize(&title_lbl, 13);

    let fav_icon = safe_icon(Some("starred-symbolic"), "emblem-favorite-symbolic");
    fav_icon.set_pixel_size(13);
    fav_icon.set_visible(item.favorite);

    let active_badge = gtk4::Label::new(Some(tr(locale, "当前", "Active")));
    active_badge.add_css_class("nyx-badge");
    active_badge.add_css_class("nyx-badge-accent");
    active_badge.set_visible(is_applied);

    let tag_lbl = gtk4::Label::new(Some(wallpaper_kind_label(item.kind, locale)));
    tag_lbl.add_css_class("nyx-badge");

    meta_row.append(&title_lbl);
    meta_row.append(&fav_icon);
    meta_row.append(&active_badge);
    meta_row.append(&tag_lbl);

    vbox.append(&pic);
    vbox.append(&meta_row);
    btn.set_child(Some(&vbox));

    if let Some(preview) = item.effective_preview_image().map(PathBuf::from) {
        load_thumbnail_async(
            ctx.runtime,
            &pic,
            preview,
            320,
            180,
            ctx.seq_guard.clone(),
            ctx.thumb_cache,
        );
    }

    (btn, pic, fav_icon, active_badge)
}

fn sync_favorite_button(
    btn: &gtk4::Button,
    icon: &gtk4::Image,
    label: &gtk4::Label,
    favorite: bool,
    locale: UiLocale,
) {
    icon.set_icon_name(Some(if favorite {
        "starred-symbolic"
    } else {
        "non-starred-symbolic"
    }));
    label.set_text(if favorite {
        tr(locale, "已收藏", "Favorited")
    } else {
        tr(locale, "收藏", "Favorite")
    });
    btn.set_tooltip_text(Some(if favorite {
        tr(locale, "取消收藏壁纸", "Remove from favorites")
    } else {
        tr(locale, "收藏此壁纸", "Add to favorites")
    }));
    set_pill_active(btn, favorite);
}

fn sync_playlist_button(
    btn: &gtk4::Button,
    lbl: &gtk4::Label,
    in_playlist: bool,
    locale: UiLocale,
) {
    set_pill_active(btn, in_playlist);
    if in_playlist {
        lbl.set_text(tr(locale, "✓ 播放列表中", "✓ In Playlist"));
        btn.set_tooltip_text(Some(tr(
            locale,
            "从轮播队列移除此壁纸",
            "Remove this wallpaper from the playlist queue",
        )));
    } else {
        lbl.set_text(tr(locale, "加入播放列表", "Add to Playlist"));
        btn.set_tooltip_text(Some(tr(
            locale,
            "将此壁纸加入轮播播放队列",
            "Add this wallpaper to the playlist queue",
        )));
    }
}

#[cfg(test)]
mod tests {
    use selandia_sys::{WallpaperResolution, WallpaperStateFile};

    use super::*;

    #[test]
    fn filter_chip_playlist_only_matches_curated_items() {
        let mut st = WallpaperStateFile::default();
        st.toggle_playlist_item("/tmp/b.png", "preview");
        let items = vec![
            WallpaperItem {
                id: "a".into(),
                workshop_id: None,
                title: "A".into(),
                kind: WallpaperKind::Video,
                source: WallpaperSource::Local,
                canonical_key: "/tmp/a.mp4".into(),
                project_dir: None,
                media_path: PathBuf::from("/tmp/a.mp4"),
                preview_path: None,
                tags: Vec::new(),
                resolution: WallpaperResolution::Uhd4K,
                dimensions: Some((3840, 2160)),
                aspect: selandia_sys::AspectCategory::Standard16x9,
                content_rating: "Everyone".into(),
                favorite: false,
                file_size_bytes: 1024,
                modified_unix_secs: 0,
            },
            WallpaperItem {
                id: "b".into(),
                workshop_id: None,
                title: "B".into(),
                kind: WallpaperKind::Image,
                source: WallpaperSource::Local,
                canonical_key: "/tmp/b.png".into(),
                project_dir: None,
                media_path: PathBuf::from("/tmp/b.png"),
                preview_path: None,
                tags: Vec::new(),
                resolution: WallpaperResolution::Uhd4K,
                dimensions: Some((3840, 2160)),
                aspect: selandia_sys::AspectCategory::Standard16x9,
                content_rating: "Everyone".into(),
                favorite: false,
                file_size_bytes: 1024,
                modified_unix_secs: 0,
            },
        ];
        let matched: Vec<_> = items
            .into_iter()
            .filter(|it| st.is_in_playlist(&it.canonical_key))
            .collect();
        assert_eq!(matched.len(), 1);
        assert_eq!(matched[0].id, "b");
    }

    #[test]
    fn filter_chip_labels_pass_single_language_copy_validation() {
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let d_loc = match loc {
                UiLocale::ZhCn => selandia_design::UiLocale::ZhCn,
                UiLocale::EnUs => selandia_design::UiLocale::EnUs,
            };
            for chip in FilterChip::ALL {
                assert_eq!(
                    selandia_design::validate_single_language_copy(d_loc, chip.label(loc)),
                    Ok(())
                );
            }
        }
    }
}
