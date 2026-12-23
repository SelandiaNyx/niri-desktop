//! Card `"wallpapers-gallery"` layout constructor, `GalleryUi` bundle, and orchestrator.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{WallpaperFitMode, default_local_wallpapers_dir};

use super::super::{WallpaperDomainShared, fit_mode_label, format_wallpaper_backend_badge};
use super::actions_apply::wire_apply_and_cycle;
use super::actions_import::wire_import_and_filters;
use super::grid_inspector::wire_grid_and_inspector;
use super::tile_widget::{FilterChip, TileWidgetMap};
use crate::domains::{
    DomainCoordinator, build_section_card, configure_ellipsize, make_pill_button, safe_icon,
    set_badge_state, set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

#[derive(Clone)]
pub(super) struct GalleryUi {
    pub(super) card: gtk4::Box,
    pub(super) active_chip: Rc<Cell<FilterChip>>,
    pub(super) favorites_only_filter: Rc<Cell<bool>>,
    pub(super) visible_limit: Rc<Cell<usize>>,
    pub(super) search_entry: gtk4::SearchEntry,
    pub(super) type_dd: gtk4::DropDown,
    pub(super) suppress_type_dd: Rc<Cell<bool>>,
    pub(super) fav_filter_btn: gtk4::ToggleButton,
    pub(super) fav_filter_icon: gtk4::Image,
    pub(super) backend_badge: gtk4::Label,
    pub(super) cycle_btn: gtk4::Button,
    pub(super) import_file_btn: gtk4::Button,
    pub(super) open_dir_btn: gtk4::Button,
    pub(super) rescan_btn: gtk4::Button,
    pub(super) dedupe_btn: gtk4::Button,
    pub(super) more_menu_btn: gtk4::MenuButton,
    pub(super) more_popover: gtk4::Popover,
    pub(super) rf_everyone_btn: gtk4::Button,
    pub(super) rf_question_btn: gtk4::Button,
    pub(super) rf_mature_btn: gtk4::Button,
    pub(super) gallery_scroll: gtk4::ScrolledWindow,
    pub(super) flow: gtk4::FlowBox,
    pub(super) insp_pic: gtk4::Picture,
    pub(super) insp_title: gtk4::Label,
    pub(super) insp_badges: gtk4::Box,
    pub(super) insp_kind_badge: gtk4::Label,
    pub(super) insp_res_badge: gtk4::Label,
    pub(super) insp_meta: gtk4::Label,
    pub(super) insp_tags: gtk4::Label,
    pub(super) item_fit_choices: [(Option<WallpaperFitMode>, &'static str); 6],
    pub(super) item_fit_dd: gtk4::DropDown,
    pub(super) suppress_fit_dd: Rc<Cell<bool>>,
    pub(super) insp_fit_hint: gtk4::Label,
    pub(super) fav_btn: gtk4::Button,
    pub(super) fav_icon: gtk4::Image,
    pub(super) playlist_btn: gtk4::Button,
    pub(super) playlist_icon: gtk4::Image,
    pub(super) apply_wp_btn: gtk4::Button,
    pub(super) insp_status: gtk4::Label,
    pub(super) empty_gallery_box: gtk4::Box,
    pub(super) empty_lbl: gtk4::Label,
    pub(super) clear_filters_btn: gtk4::Button,
    pub(super) load_more_btn: gtk4::Button,
    pub(super) filtered_keys: Rc<RefCell<Vec<String>>>,
    pub(super) tile_widgets: TileWidgetMap,
    pub(super) tile_pics: Rc<RefCell<Vec<gtk4::Picture>>>,
    pub(super) gallery_seq: Rc<Cell<u64>>,
    pub(super) apply_busy: Rc<Cell<bool>>,
    pub(super) insp_pic_seq: Rc<Cell<u64>>,
    pub(super) lwe_installed: bool,
}

pub(in crate::domains::wallpapers) fn build_gallery_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    shared: &WallpaperDomainShared,
    loc: UiLocale,
) -> gtk4::Box {
    let active_chip = Rc::new(Cell::new(FilterChip::All));
    let favorites_only_filter = Rc::new(Cell::new(false));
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
    cycle_btn.add_css_class("nd-pill-btn");
    set_pointer(&cycle_btn);
    gal_actions.append(&cycle_btn);

    // Compact 2-row toolbar (~72px total instead of 5 stacked bars):
    // Row 1: [SearchEntry hexpand] [Type DropDown] [Favorites Toggle] [Import Primary] [⋯ Menu]
    // Row 2: [Workshop Rating Toggles] ... [Local Directory Badge]
    let toolbar_row1 = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    toolbar_row1.set_hexpand(true);

    let search_entry = gtk4::SearchEntry::builder()
        .placeholder_text(tr(
            loc,
            "搜索壁纸标题、标签或工坊编号…",
            "Search title, tag, or Workshop ID...",
        ))
        .hexpand(true)
        .valign(gtk4::Align::Center)
        .build();

    let dd_labels: Vec<&str> = FilterChip::DROPDOWN.iter().map(|c| c.label(loc)).collect();
    let type_dd = gtk4::DropDown::from_strings(&dd_labels);
    type_dd.set_selected(0);
    type_dd.set_valign(gtk4::Align::Center);
    type_dd.set_tooltip_text(Some(tr(
        loc,
        "按壁纸来源或媒体类型筛选",
        "Filter wallpapers by source or media type",
    )));
    type_dd.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "筛选类型",
        "Filter Type",
    ))]);
    set_pointer(&type_dd);
    let suppress_type_dd = Rc::new(Cell::new(false));

    let fav_filter_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    let fav_filter_icon = safe_icon(Some("non-starred-symbolic"), "starred-symbolic");
    fav_filter_icon.set_pixel_size(14);
    let fav_filter_lbl = gtk4::Label::new(Some(tr(loc, "收藏", "Favorites")));
    fav_filter_box.append(&fav_filter_icon);
    fav_filter_box.append(&fav_filter_lbl);
    let fav_filter_btn = gtk4::ToggleButton::builder()
        .child(&fav_filter_box)
        .valign(gtk4::Align::Center)
        .build();
    fav_filter_btn.add_css_class("nd-pill-btn");
    fav_filter_btn.set_tooltip_text(Some(tr(
        loc,
        "仅显示已收藏的壁纸",
        "Show favorited wallpapers only",
    )));
    set_pointer(&fav_filter_btn);

    let import_file_btn = gtk4::Button::with_label(tr(loc, "导入壁纸", "Import"));
    import_file_btn.add_css_class("nd-action-primary");
    import_file_btn.set_valign(gtk4::Align::Center);
    import_file_btn.set_tooltip_text(Some(tr(
        loc,
        "导入本地图片或视频壁纸至本地壁纸目录",
        "Import local image or video wallpaper into the local library",
    )));
    set_pointer(&import_file_btn);

    // Secondary library maintenance actions folded into a `⋯` MenuButton popover
    let open_dir_btn = gtk4::Button::with_label(tr(loc, "打开本地目录", "Open Folder"));
    open_dir_btn.add_css_class("nd-pill-btn");
    open_dir_btn.set_halign(gtk4::Align::Fill);
    set_pointer(&open_dir_btn);

    let rescan_btn = gtk4::Button::with_label(tr(loc, "重新扫描壁纸库", "Rescan Library"));
    rescan_btn.add_css_class("nd-pill-btn");
    rescan_btn.set_halign(gtk4::Align::Fill);
    set_pointer(&rescan_btn);

    let dedupe_btn = gtk4::Button::with_label(tr(loc, "清理重复文件…", "Remove Duplicates…"));
    dedupe_btn.add_css_class("nd-action-danger");
    dedupe_btn.set_halign(gtk4::Align::Fill);
    set_pointer(&dedupe_btn);

    let more_pop_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    more_pop_box.add_css_class("nd-cpu-popover-body");
    more_pop_box.append(&open_dir_btn);
    more_pop_box.append(&rescan_btn);
    more_pop_box.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
    more_pop_box.append(&dedupe_btn);

    let more_popover = gtk4::Popover::builder().child(&more_pop_box).build();
    let more_icon = safe_icon(Some("view-more-symbolic"), "open-menu-symbolic");
    more_icon.set_pixel_size(16);
    let more_menu_btn = gtk4::MenuButton::builder()
        .child(&more_icon)
        .popover(&more_popover)
        .valign(gtk4::Align::Center)
        .build();
    more_menu_btn.add_css_class("nd-cpu-menu");
    let more_tip = tr(loc, "更多壁纸库操作", "More library actions");
    more_menu_btn.set_tooltip_text(Some(more_tip));
    more_menu_btn.update_property(&[gtk4::accessible::Property::Label(more_tip)]);
    set_pointer(&more_menu_btn);

    toolbar_row1.append(&search_entry);
    toolbar_row1.append(&type_dd);
    toolbar_row1.append(&fav_filter_btn);
    toolbar_row1.append(&import_file_btn);
    toolbar_row1.append(&more_menu_btn);
    gal_body.append(&toolbar_row1);

    // Row 2: Steam Workshop multi-select rating toggles + fixed local directory badge
    let toolbar_row2 = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    toolbar_row2.set_hexpand(true);

    let rating_group = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    rating_group.set_valign(gtk4::Align::Center);
    let rating_lbl = gtk4::Label::new(Some(tr(loc, "工坊分级", "Workshop rating")));
    rating_lbl.add_css_class("nd-caption");
    rating_lbl.set_margin_end(2);
    rating_group.append(&rating_lbl);

    let init_rf = initial.wallpaper_state.rating_filter.clone();
    let rf_everyone_btn = make_pill_button(tr(loc, "全年龄", "Everyone"), init_rf.everyone);
    let rf_question_btn = make_pill_button(tr(loc, "轻度", "Questionable"), init_rf.questionable);
    let rf_mature_btn = make_pill_button(tr(loc, "成人", "Mature"), init_rf.mature);
    rating_group.append(&rf_everyone_btn);
    rating_group.append(&rf_question_btn);
    rating_group.append(&rf_mature_btn);

    let row2_spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    row2_spacer.set_hexpand(true);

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
    fixed_dir_badge.add_css_class("nd-badge");
    fixed_dir_badge.add_css_class("nd-user-content");
    fixed_dir_badge.set_valign(gtk4::Align::Center);
    fixed_dir_badge.set_tooltip_text(Some(&fixed_dir_full));

    toolbar_row2.append(&rating_group);
    toolbar_row2.append(&row2_spacer);
    toolbar_row2.append(&fixed_dir_badge);
    gal_body.append(&toolbar_row2);

    // Split Gallery (left) + Inspector Pane (right)
    let split = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    split.set_hexpand(true);

    let gallery_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(460)
        .max_content_height(540)
        .hexpand(true)
        .build();
    gallery_scroll.add_css_class("nd-inset");

    let flow = gtk4::FlowBox::builder()
        .max_children_per_line(4)
        .min_children_per_line(1)
        .selection_mode(gtk4::SelectionMode::None)
        .column_spacing(8)
        .row_spacing(8)
        .homogeneous(true)
        .hexpand(true)
        .valign(gtk4::Align::Start)
        .build();
    flow.add_css_class("nd-tile-grid");
    gallery_scroll.set_child(Some(&flow));

    // Right Inspector Pane (borderless recessed `.nd-inset` clamped to 280px so high-res previews
    // never steal width from the multi-column gallery FlowBox).
    let inspector = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    inspector.add_css_class("nd-inset");
    inspector.set_size_request(280, -1);
    inspector.set_hexpand(false);
    inspector.set_valign(gtk4::Align::Start);

    let insp_pic = gtk4::Picture::builder()
        .content_fit(gtk4::ContentFit::Cover)
        .can_shrink(true)
        .hexpand(false)
        .vexpand(false)
        .build();
    insp_pic.set_size_request(260, 146);
    insp_pic.set_overflow(gtk4::Overflow::Hidden);
    let insp_pic_vclamp = libadwaita::Clamp::builder()
        .orientation(gtk4::Orientation::Vertical)
        .maximum_size(146)
        .tightening_threshold(146)
        .child(&insp_pic)
        .build();
    let insp_pic_frame = libadwaita::Clamp::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .maximum_size(260)
        .tightening_threshold(260)
        .hexpand(false)
        .child(&insp_pic_vclamp)
        .build();

    let insp_title = gtk4::Label::new(Some(tr(loc, "未选择壁纸", "No Wallpaper Selected")));
    insp_title.add_css_class("nd-row-title");
    insp_title.add_css_class("nd-user-content");
    insp_title.set_halign(gtk4::Align::Start);
    configure_ellipsize(&insp_title, 26);

    let insp_badges = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let insp_kind_badge = gtk4::Label::new(None);
    insp_kind_badge.add_css_class("nd-badge");
    insp_kind_badge.add_css_class("nd-badge-accent");
    let insp_res_badge = gtk4::Label::new(None);
    insp_res_badge.add_css_class("nd-badge");
    insp_res_badge.add_css_class("nd-tabular");
    insp_badges.append(&insp_kind_badge);
    insp_badges.append(&insp_res_badge);
    insp_badges.set_visible(false);

    let insp_meta = gtk4::Label::new(None);
    insp_meta.add_css_class("nd-caption");
    insp_meta.set_halign(gtk4::Align::Start);
    insp_meta.set_wrap(true);
    insp_meta.set_xalign(0.0);

    let insp_tags = gtk4::Label::new(None);
    insp_tags.add_css_class("nd-caption");
    insp_tags.set_halign(gtk4::Align::Start);
    configure_ellipsize(&insp_tags, 32);

    // Compact per-wallpaper fit override DropDown (replaces 6-button pill grid)
    let item_fit_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let item_fit_hdr = gtk4::Label::new(Some(tr(loc, "独立适配", "Fit")));
    item_fit_hdr.add_css_class("nd-caption");
    item_fit_hdr.set_valign(gtk4::Align::Center);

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
    let item_fit_labels: Vec<&str> = item_fit_choices.iter().map(|(_, l)| *l).collect();
    let item_fit_dd = gtk4::DropDown::from_strings(&item_fit_labels);
    item_fit_dd.set_selected(0);
    item_fit_dd.set_hexpand(true);
    item_fit_dd.set_valign(gtk4::Align::Center);
    item_fit_dd.set_tooltip_text(Some(tr(
        loc,
        "为此壁纸单独覆盖全局画面适配模式",
        "Override the global fit mode for this wallpaper",
    )));
    item_fit_dd.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "此壁纸独立适配",
        "Per-wallpaper fit",
    ))]);
    set_pointer(&item_fit_dd);
    let suppress_fit_dd = Rc::new(Cell::new(false));
    item_fit_row.append(&item_fit_hdr);
    item_fit_row.append(&item_fit_dd);

    let insp_fit_hint = gtk4::Label::new(None);
    insp_fit_hint.add_css_class("nd-caption");
    insp_fit_hint.set_halign(gtk4::Align::Start);
    insp_fit_hint.set_wrap(true);
    insp_fit_hint.set_xalign(0.0);

    // Compact single action bar: [Apply Primary (hexpand)] [★ Favorite icon] [+ Playlist icon]
    let insp_btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let apply_wp_btn = gtk4::Button::with_label(tr(loc, "应用此壁纸", "Apply Wallpaper"));
    apply_wp_btn.add_css_class("nd-action-primary");
    apply_wp_btn.set_hexpand(true);
    set_pointer(&apply_wp_btn);

    let fav_icon = safe_icon(Some("non-starred-symbolic"), "starred-symbolic");
    fav_icon.set_pixel_size(16);
    let fav_btn = gtk4::Button::builder().child(&fav_icon).build();
    fav_btn.add_css_class("nd-pill-btn");
    fav_btn.add_css_class("icon-only");
    fav_btn.set_valign(gtk4::Align::Center);
    let init_fav_tip = tr(loc, "收藏此壁纸", "Add to favorites");
    fav_btn.set_tooltip_text(Some(init_fav_tip));
    fav_btn.update_property(&[gtk4::accessible::Property::Label(init_fav_tip)]);
    set_pointer(&fav_btn);

    let playlist_icon = safe_icon(Some("list-add-symbolic"), "view-list-symbolic");
    playlist_icon.set_pixel_size(16);
    let playlist_btn = gtk4::Button::builder().child(&playlist_icon).build();
    playlist_btn.add_css_class("nd-pill-btn");
    playlist_btn.add_css_class("icon-only");
    playlist_btn.set_valign(gtk4::Align::Center);
    let init_pl_tip = tr(
        loc,
        "将此壁纸加入轮播播放队列",
        "Add this wallpaper to the playlist queue",
    );
    playlist_btn.set_tooltip_text(Some(init_pl_tip));
    playlist_btn.update_property(&[gtk4::accessible::Property::Label(init_pl_tip)]);
    set_pointer(&playlist_btn);

    insp_btn_row.append(&apply_wp_btn);
    insp_btn_row.append(&fav_btn);
    insp_btn_row.append(&playlist_btn);

    let insp_status = gtk4::Label::new(Some(tr(
        loc,
        "点击任意缩略图可预览详情。",
        "Select any thumbnail to inspect details.",
    )));
    insp_status.add_css_class("nd-caption");
    insp_status.set_halign(gtk4::Align::Start);
    insp_status.set_wrap(true);
    insp_status.set_xalign(0.0);

    inspector.append(&insp_pic_frame);
    inspector.append(&insp_title);
    inspector.append(&insp_badges);
    inspector.append(&insp_meta);
    inspector.append(&insp_tags);
    inspector.append(&item_fit_row);
    inspector.append(&insp_fit_hint);
    inspector.append(&insp_btn_row);
    inspector.append(&insp_status);

    let gallery_col = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    gallery_col.set_hexpand(true);

    let empty_gallery_box = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    empty_gallery_box.add_css_class("nd-inset");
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
    empty_lbl.add_css_class("nd-section-title");
    empty_lbl.set_wrap(true);
    empty_lbl.set_justify(gtk4::Justification::Center);
    let clear_filters_btn = gtk4::Button::with_label(tr(loc, "清除筛选条件", "Clear Filters"));
    clear_filters_btn.add_css_class("nd-action-primary");
    clear_filters_btn.set_halign(gtk4::Align::Center);
    set_pointer(&clear_filters_btn);
    empty_gallery_box.append(&empty_icon);
    empty_gallery_box.append(&empty_lbl);
    empty_gallery_box.append(&clear_filters_btn);
    empty_gallery_box.set_visible(false);

    gallery_col.append(&empty_gallery_box);
    gallery_col.append(&gallery_scroll);

    let load_more_btn = gtk4::Button::with_label(tr(loc, "加载更多壁纸", "Load More Wallpapers"));
    load_more_btn.add_css_class("nd-pill-btn");
    load_more_btn.set_visible(false);
    set_pointer(&load_more_btn);
    gallery_col.append(&load_more_btn);

    let inspector_clamp = libadwaita::Clamp::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .maximum_size(280)
        .tightening_threshold(280)
        .hexpand(false)
        .valign(gtk4::Align::Start)
        .child(&inspector)
        .build();

    split.append(&gallery_col);
    split.append(&inspector_clamp);
    gal_body.append(&split);

    type TileWidgetMap = Rc<RefCell<HashMap<String, (gtk4::Button, gtk4::Image, gtk4::Label)>>>;
    let filtered_keys: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let tile_widgets: TileWidgetMap = Rc::new(RefCell::new(HashMap::new()));
    let tile_pics: Rc<RefCell<Vec<gtk4::Picture>>> = Rc::new(RefCell::new(Vec::new()));
    let gallery_seq = Rc::new(Cell::new(0_u64));
    let apply_busy = Rc::new(Cell::new(false));
    let insp_pic_seq = Rc::new(Cell::new(0_u64));


    let ui = GalleryUi {
        card: gal_card, active_chip, favorites_only_filter, visible_limit, search_entry, type_dd,
        suppress_type_dd, fav_filter_btn, fav_filter_icon, backend_badge, cycle_btn,
        import_file_btn, open_dir_btn, rescan_btn, dedupe_btn, more_menu_btn, more_popover,
        rf_everyone_btn, rf_question_btn, rf_mature_btn, gallery_scroll, flow, insp_pic,
        insp_title, insp_badges, insp_kind_badge, insp_res_badge, insp_meta, insp_tags,
        item_fit_choices, item_fit_dd, suppress_fit_dd, insp_fit_hint, fav_btn, fav_icon,
        playlist_btn, playlist_icon, apply_wp_btn, insp_status, empty_gallery_box, empty_lbl,
        clear_filters_btn, load_more_btn, filtered_keys, tile_widgets, tile_pics, gallery_seq,
        apply_busy, insp_pic_seq, lwe_installed,
    };
    let grid = wire_grid_and_inspector(&ui, runtime, coord, shared, loc);
    wire_import_and_filters(&ui, &grid, runtime, coord, shared, loc);
    wire_apply_and_cycle(&ui, &grid, runtime, coord, shared, loc);
    (grid.rebuild_gallery)();
    ui.card
}
