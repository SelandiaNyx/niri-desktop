//! Header actions and 2-row toolbar builder for `"wallpapers-gallery"`, plus pure Bidi-safe
//! local wallpaper directory display formatting.
//!
//! - **Owns**: [`GalleryToolbarParts`], [`build_gallery_toolbar`], [`sanitize_path_display`],
//!   and [`format_fixed_dir_display`].
//! - **Does NOT own**: signal wiring (`actions_import/`, `actions_apply.rs`, `grid_inspector/`),
//!   grid/inspector widgets (`grid_pane.rs`, `inspector_pane.rs`), or raw filesystem I/O (only
//!   formatted strings are sanitized; backend `PathBuf` handling is untouched).
//! - **Safety**: zero `unsafe`, zero panicking production paths, Unicode Bidi and C0/C1 control
//!   characters stripped strictly at the GTK label/tooltip display boundary.

use std::path::{Path, PathBuf};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{WallpaperBackendsInstalled, WallpaperRatingFilter, default_local_wallpapers_dir};

use super::super::super::format_wallpaper_backend_badge;
use super::super::tile_widget::FilterChip;
use crate::domains::{make_pill_button, safe_icon, set_badge_state, set_pointer};

/// Pre-built header action widgets and 2-row toolbar widgets for `wallpapers-gallery`.
pub(super) struct GalleryToolbarParts {
    pub(super) backend_badge: gtk4::Label,
    pub(super) cycle_btn: gtk4::Button,
    pub(super) row1: gtk4::Box,
    pub(super) row2: gtk4::Box,
    pub(super) search_entry: gtk4::SearchEntry,
    pub(super) type_dd: gtk4::DropDown,
    pub(super) fav_filter_btn: gtk4::ToggleButton,
    pub(super) fav_filter_icon: gtk4::Image,
    pub(super) import_file_btn: gtk4::Button,
    pub(super) open_dir_btn: gtk4::Button,
    pub(super) rescan_btn: gtk4::Button,
    pub(super) dedupe_btn: gtk4::Button,
    pub(super) more_menu_btn: gtk4::MenuButton,
    pub(super) more_popover: gtk4::Popover,
    pub(super) rf_everyone_btn: gtk4::Button,
    pub(super) rf_question_btn: gtk4::Button,
    pub(super) rf_mature_btn: gtk4::Button,
}

/// Returns `true` for the canonical 17 Unicode Bidi, zero-width, and BOM format characters
/// that can spoof visual reading order or hide characters inside GTK labels or tooltips.
const fn is_bidi_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Collapse `\r`/`\n`/`\t` and non-control whitespace runs before stripping the canonical 17
/// Unicode Bidi/zero-width/BOM format chars and C0/C1 controls strictly at the GTK display
/// boundary so spoofed `$HOME` or directory names cannot reorder labels or glue words together.
pub(super) fn sanitize_path_display(raw: &str) -> String {
    let mut cleaned = String::with_capacity(raw.len());
    // Start true so leading whitespace is suppressed without a separate trim_start pass.
    let mut prev_space = true;

    for c in raw.chars() {
        if matches!(c, '\r' | '\n' | '\t') || (!c.is_control() && c.is_whitespace()) {
            if !prev_space {
                cleaned.push(' ');
                prev_space = true;
            }
            continue;
        }
        if is_bidi_format_char(c) || c.is_control() {
            continue;
        }
        cleaned.push(c);
        prev_space = false;
    }

    while cleaned.ends_with(' ') {
        cleaned.pop();
    }
    cleaned
}

/// Format the local wallpapers directory for display, compacting a non-root `home` prefix to
/// `~/...` and sanitizing Bidi/control characters without altering the underlying `Path`.
pub(super) fn format_fixed_dir_display(path: &Path, home: Option<&Path>) -> String {
    let raw = home
        .filter(|h| !h.as_os_str().is_empty() && *h != Path::new("/"))
        .and_then(|h| path.strip_prefix(h).ok())
        .map(|rel| {
            if rel.as_os_str().is_empty() {
                "~".to_string()
            } else {
                format!("~/{}", rel.display())
            }
        })
        .unwrap_or_else(|| path.display().to_string());
    sanitize_path_display(&raw)
}

/// Build the card header badge/cycle button plus the compact 2-row gallery toolbar.
pub(super) fn build_gallery_toolbar(
    backends: WallpaperBackendsInstalled,
    init_rf: &WallpaperRatingFilter,
    loc: UiLocale,
) -> GalleryToolbarParts {
    let (backend_kind, backend_txt, backend_tip) = format_wallpaper_backend_badge(backends, loc);
    let backend_badge = gtk4::Label::new(None);
    set_badge_state(&backend_badge, backend_kind, backend_txt);
    backend_badge.set_tooltip_text(Some(backend_tip));

    let cycle_btn = gtk4::Button::with_label(tr(loc, "切换下一张", "Next Wallpaper"));
    cycle_btn.add_css_class("nd-pill-btn");
    set_pointer(&cycle_btn);

    // Compact 2-row toolbar (~72px total instead of 5 stacked bars):
    // Row 1: [SearchEntry hexpand] [Type DropDown] [Favorites Toggle] [Import Primary] [⋯ Menu]
    // Row 2: [Workshop Rating Toggles] ... [Local Directory Badge]
    let row1 = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    row1.set_hexpand(true);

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

    row1.append(&search_entry);
    row1.append(&type_dd);
    row1.append(&fav_filter_btn);
    row1.append(&import_file_btn);
    row1.append(&more_menu_btn);

    // Row 2: Steam Workshop multi-select rating toggles + fixed local directory badge
    let row2 = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    row2.set_hexpand(true);

    let rating_group = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    rating_group.set_valign(gtk4::Align::Center);
    let rating_lbl = gtk4::Label::new(Some(tr(loc, "工坊分级", "Workshop rating")));
    rating_lbl.add_css_class("nd-caption");
    rating_lbl.set_margin_end(2);
    rating_group.append(&rating_lbl);

    let rf_everyone_btn = make_pill_button(tr(loc, "全年龄", "Everyone"), init_rf.everyone);
    let rf_question_btn = make_pill_button(tr(loc, "轻度", "Questionable"), init_rf.questionable);
    let rf_mature_btn = make_pill_button(tr(loc, "成人", "Mature"), init_rf.mature);
    rating_group.append(&rf_everyone_btn);
    rating_group.append(&rf_question_btn);
    rating_group.append(&rf_mature_btn);

    let row2_spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    row2_spacer.set_hexpand(true);

    let fixed_dir_path = default_local_wallpapers_dir();
    let home_dir = std::env::var_os("HOME").map(PathBuf::from);
    let fixed_dir_display = format_fixed_dir_display(&fixed_dir_path, home_dir.as_deref());
    let fixed_dir_tooltip = sanitize_path_display(&fixed_dir_path.display().to_string());
    let fixed_dir_badge = gtk4::Label::new(Some(&fixed_dir_display));
    fixed_dir_badge.add_css_class("nd-badge");
    fixed_dir_badge.add_css_class("nd-user-content");
    fixed_dir_badge.set_valign(gtk4::Align::Center);
    fixed_dir_badge.set_tooltip_text(Some(&fixed_dir_tooltip));

    row2.append(&rating_group);
    row2.append(&row2_spacer);
    row2.append(&fixed_dir_badge);

    GalleryToolbarParts {
        backend_badge,
        cycle_btn,
        row1,
        row2,
        search_entry,
        type_dd,
        fav_filter_btn,
        fav_filter_icon,
        import_file_btn,
        open_dir_btn,
        rescan_btn,
        dedupe_btn,
        more_menu_btn,
        more_popover,
        rf_everyone_btn,
        rf_question_btn,
        rf_mature_btn,
    }
}
