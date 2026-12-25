//! Right-hand clamped inspector pane builder for `"wallpapers-gallery"` and pure per-wallpaper
//! fit-override choice table.
//!
//! - **Owns**: [`DEFAULT_VISIBLE_LIMIT`], [`GalleryInspectorParts`], [`build_item_fit_choices`],
//!   and [`build_inspector_pane`].
//! - **Does NOT own**: inspector updates or async preview loading (`grid_inspector/inspector.rs`),
//!   apply/favorite/playlist click wiring (`actions_apply.rs`), or toolbar/grid widgets.
//! - **Safety**: zero `unsafe`, zero panicking production paths; preview and pane are strictly
//!   clamped (`260×146` / `280px`) so high-res artwork never steals width from the gallery grid.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::WallpaperFitMode;

use super::super::super::fit_mode_label;
use crate::domains::{configure_ellipsize, safe_icon, set_pointer};

/// Initial number of wallpaper tiles rendered before clicking "Load More Wallpapers".
pub(super) const DEFAULT_VISIBLE_LIMIT: usize = 72;

/// Pre-built right-hand inspector pane widgets for `wallpapers-gallery`.
pub(super) struct GalleryInspectorParts {
    pub(super) clamp: libadwaita::Clamp,
    pub(super) pic: gtk4::Picture,
    pub(super) title: gtk4::Label,
    pub(super) badges: gtk4::Box,
    pub(super) kind_badge: gtk4::Label,
    pub(super) res_badge: gtk4::Label,
    pub(super) meta: gtk4::Label,
    pub(super) tags: gtk4::Label,
    pub(super) item_fit_choices: [(Option<WallpaperFitMode>, &'static str); 6],
    pub(super) item_fit_dd: gtk4::DropDown,
    pub(super) fit_hint: gtk4::Label,
    pub(super) fav_btn: gtk4::Button,
    pub(super) fav_icon: gtk4::Image,
    pub(super) playlist_btn: gtk4::Button,
    pub(super) playlist_icon: gtk4::Image,
    pub(super) apply_wp_btn: gtk4::Button,
    pub(super) status: gtk4::Label,
}

/// Pure ordered choice table for the per-wallpaper fit override dropdown.
pub(super) fn build_item_fit_choices(loc: UiLocale) -> [(Option<WallpaperFitMode>, &'static str); 6] {
    [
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
    ]
}

/// Build the recessed, 280px-clamped right inspector pane with preview thumbnail, metadata,
/// per-wallpaper fit override dropdown, and apply/favorite/playlist action bar.
pub(super) fn build_inspector_pane(loc: UiLocale) -> GalleryInspectorParts {
    // Borderless recessed `.nd-inset` clamped to 280px so high-res previews never steal width
    // from the multi-column gallery FlowBox.
    let inspector = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    inspector.add_css_class("nd-inset");
    inspector.set_size_request(280, -1);
    inspector.set_hexpand(false);
    inspector.set_valign(gtk4::Align::Start);

    let pic = gtk4::Picture::builder()
        .content_fit(gtk4::ContentFit::Cover)
        .can_shrink(true)
        .hexpand(false)
        .vexpand(false)
        .build();
    pic.set_size_request(260, 146);
    pic.set_overflow(gtk4::Overflow::Hidden);
    let pic_vclamp = libadwaita::Clamp::builder()
        .orientation(gtk4::Orientation::Vertical)
        .maximum_size(146)
        .tightening_threshold(146)
        .child(&pic)
        .build();
    let pic_frame = libadwaita::Clamp::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .maximum_size(260)
        .tightening_threshold(260)
        .hexpand(false)
        .child(&pic_vclamp)
        .build();

    let title = gtk4::Label::new(Some(tr(loc, "未选择壁纸", "No Wallpaper Selected")));
    title.add_css_class("nd-row-title");
    title.add_css_class("nd-user-content");
    title.set_halign(gtk4::Align::Start);
    configure_ellipsize(&title, 26);

    let badges = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let kind_badge = gtk4::Label::new(None);
    kind_badge.add_css_class("nd-badge");
    kind_badge.add_css_class("nd-badge-accent");
    let res_badge = gtk4::Label::new(None);
    res_badge.add_css_class("nd-badge");
    res_badge.add_css_class("nd-tabular");
    badges.append(&kind_badge);
    badges.append(&res_badge);
    badges.set_visible(false);

    let meta = gtk4::Label::new(None);
    meta.add_css_class("nd-caption");
    meta.set_halign(gtk4::Align::Start);
    meta.set_wrap(true);
    meta.set_xalign(0.0);

    let tags = gtk4::Label::new(None);
    tags.add_css_class("nd-caption");
    tags.set_halign(gtk4::Align::Start);
    configure_ellipsize(&tags, 32);

    // Compact per-wallpaper fit override DropDown (replaces 6-button pill grid)
    let item_fit_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let item_fit_hdr = gtk4::Label::new(Some(tr(loc, "独立适配", "Fit")));
    item_fit_hdr.add_css_class("nd-caption");
    item_fit_hdr.set_valign(gtk4::Align::Center);

    let item_fit_choices = build_item_fit_choices(loc);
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
    item_fit_row.append(&item_fit_hdr);
    item_fit_row.append(&item_fit_dd);

    let fit_hint = gtk4::Label::new(None);
    fit_hint.add_css_class("nd-caption");
    fit_hint.set_halign(gtk4::Align::Start);
    fit_hint.set_wrap(true);
    fit_hint.set_xalign(0.0);

    // Compact single action bar: [Apply Primary (hexpand)] [★ Favorite icon] [+ Playlist icon]
    let btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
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

    btn_row.append(&apply_wp_btn);
    btn_row.append(&fav_btn);
    btn_row.append(&playlist_btn);

    let status = gtk4::Label::new(Some(tr(
        loc,
        "点击任意缩略图可预览详情。",
        "Select any thumbnail to inspect details.",
    )));
    status.add_css_class("nd-caption");
    status.set_halign(gtk4::Align::Start);
    status.set_wrap(true);
    status.set_xalign(0.0);

    inspector.append(&pic_frame);
    inspector.append(&title);
    inspector.append(&badges);
    inspector.append(&meta);
    inspector.append(&tags);
    inspector.append(&item_fit_row);
    inspector.append(&fit_hint);
    inspector.append(&btn_row);
    inspector.append(&status);

    let clamp = libadwaita::Clamp::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .maximum_size(280)
        .tightening_threshold(280)
        .hexpand(false)
        .valign(gtk4::Align::Start)
        .child(&inspector)
        .build();

    GalleryInspectorParts {
        clamp,
        pic,
        title,
        badges,
        kind_badge,
        res_badge,
        meta,
        tags,
        item_fit_choices,
        item_fit_dd,
        fit_hint,
        fav_btn,
        fav_icon,
        playlist_btn,
        playlist_icon,
        apply_wp_btn,
        status,
    }
}
