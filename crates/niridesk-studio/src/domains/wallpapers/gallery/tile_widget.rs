//! `FilterChip`, `GalleryTileContext`, inspector fit hint formatter, and tile widget
//! builders for `wallpapers::gallery`.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{WallpaperFitMode, WallpaperItem, WallpaperKind};

use super::super::{ThumbCache, fit_mode_label, load_thumbnail_async};
use crate::domains::{configure_ellipsize, safe_icon, set_pill_active, set_pointer};
use crate::i18n_helpers::{localize_wallpaper_title, wallpaper_kind_label};
use crate::runtime::StudioRuntime;

pub(super) type TileWidgetMap =
    Rc<RefCell<HashMap<String, (gtk4::Button, gtk4::Image, gtk4::Label)>>>;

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
    #[cfg(test)]
    pub(super) const ALL: [Self; 8] = [
        Self::All,
        Self::LocalOnly,
        Self::WorkshopOnly,
        Self::StaticImage,
        Self::Video,
        Self::Scene,
        Self::FavoritesOnly,
        Self::PlaylistOnly,
    ];

    /// Primary source/type options exposed in the compact gallery filter DropDown
    /// (favorites is an orthogonal toggle chip so users can combine e.g. Local + Favorites).
    pub(super) const DROPDOWN: [Self; 7] = [
        Self::All,
        Self::LocalOnly,
        Self::WorkshopOnly,
        Self::StaticImage,
        Self::Video,
        Self::Scene,
        Self::PlaylistOnly,
    ];

    pub(super) fn label(self, locale: UiLocale) -> &'static str {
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

pub(super) struct GalleryTileContext<'a> {
    pub(super) runtime: &'a StudioRuntime,
    pub(super) locale: UiLocale,
    pub(super) seq_guard: Option<(Rc<Cell<u64>>, u64)>,
    pub(super) thumb_cache: Option<&'a Rc<RefCell<ThumbCache>>>,
}


pub(super) fn format_inspector_fit_hint(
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
            WallpaperFitMode::Center => {
                format!("Active: {} (downscales oversized)", fit_mode_label(m, loc))
            }
            _ => format!("Active: {}", fit_mode_label(m, loc)),
        },
    }
}

pub(super) fn build_gallery_tile(
    ctx: &GalleryTileContext<'_>,
    item: &WallpaperItem,
    idx: usize,
    is_selected: bool,
    is_applied: bool,
) -> (gtk4::Button, gtk4::Picture, gtk4::Image, gtk4::Label) {
    let locale = ctx.locale;
    let btn = gtk4::Button::new();
    btn.add_css_class("nd-wallpaper-tile");
    if is_applied {
        btn.add_css_class("active");
    }
    if is_selected {
        btn.add_css_class("selected");
    }
    set_pointer(&btn);

    let vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    let pic = gtk4::Picture::builder()
        .content_fit(gtk4::ContentFit::Cover)
        .can_shrink(true)
        .hexpand(true)
        .vexpand(false)
        .build();
    pic.set_size_request(164, 92);
    pic.set_overflow(gtk4::Overflow::Hidden);
    // Clamp Picture's natural size to thumbnail proportions so FlowBox packs 3–4 columns
    // instead of expanding natural width from raw texture dimensions and collapsing to 1 column.
    let pic_vclamp = libadwaita::Clamp::builder()
        .orientation(gtk4::Orientation::Vertical)
        .maximum_size(96)
        .tightening_threshold(96)
        .child(&pic)
        .build();
    let pic_hclamp = libadwaita::Clamp::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .maximum_size(184)
        .tightening_threshold(184)
        .child(&pic_vclamp)
        .build();

    let meta_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    let title_txt = localize_wallpaper_title(item, idx, locale);
    let title_lbl = gtk4::Label::new(Some(&title_txt));
    title_lbl.add_css_class("nd-caption");
    title_lbl.add_css_class("nd-user-content");
    title_lbl.set_halign(gtk4::Align::Fill);
    title_lbl.set_xalign(0.0);
    title_lbl.set_hexpand(true);
    title_lbl.set_width_chars(1);
    title_lbl.set_tooltip_text(Some(&title_txt));
    configure_ellipsize(&title_lbl, 16);

    let fav_icon = safe_icon(Some("starred-symbolic"), "emblem-favorite-symbolic");
    fav_icon.set_pixel_size(13);
    fav_icon.set_visible(item.favorite);

    let active_badge = gtk4::Label::new(Some(tr(locale, "当前", "Active")));
    active_badge.add_css_class("nd-badge");
    active_badge.add_css_class("nd-badge-accent");
    active_badge.set_visible(is_applied);

    meta_row.append(&title_lbl);
    meta_row.append(&fav_icon);
    meta_row.append(&active_badge);
    // Highlight dynamic/video wallpapers without repeating "Static" badges across static photos.
    if item.kind != WallpaperKind::Image {
        let tag_lbl = gtk4::Label::new(Some(wallpaper_kind_label(item.kind, locale)));
        tag_lbl.add_css_class("nd-badge");
        meta_row.append(&tag_lbl);
    }

    vbox.append(&pic_hclamp);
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

pub(super) fn sync_favorite_button(
    btn: &gtk4::Button,
    icon: &gtk4::Image,
    favorite: bool,
    locale: UiLocale,
) {
    icon.set_icon_name(Some(if favorite {
        "starred-symbolic"
    } else {
        "non-starred-symbolic"
    }));
    let tip = if favorite {
        tr(locale, "已收藏 · 点击取消收藏", "Favorited · Click to remove")
    } else {
        tr(locale, "收藏此壁纸", "Add to favorites")
    };
    btn.set_tooltip_text(Some(tip));
    btn.update_property(&[gtk4::accessible::Property::Label(tip)]);
    set_pill_active(btn, favorite);
}

pub(super) fn sync_playlist_button(
    btn: &gtk4::Button,
    icon: &gtk4::Image,
    in_playlist: bool,
    locale: UiLocale,
) {
    set_pill_active(btn, in_playlist);
    icon.set_icon_name(Some(if in_playlist {
        "object-select-symbolic"
    } else {
        "list-add-symbolic"
    }));
    let tip = if in_playlist {
        tr(
            locale,
            "已在播放列表中 · 点击移出轮播队列",
            "In playlist · Click to remove from rotation queue",
        )
    } else {
        tr(
            locale,
            "加入轮播播放列表",
            "Add this wallpaper to the playlist queue",
        )
    };
    btn.set_tooltip_text(Some(tip));
    btn.update_property(&[gtk4::accessible::Property::Label(tip)]);
}
