//! Pure gallery filtering, sorting, selection fallback, and localized copy formatters for
//! `"wallpapers-gallery"`.
//!
//! - **Owns**: GTK-free helpers that translate [`FilterChip`] selections into
//!   [`WallpaperLibraryFilter`], filter/sort library items, preserve valid selections across
//!   rebuilds, and format single-language hero/empty/load-more/inspector/rescan strings.
//! - **Does NOT own**: GTK widgets, `thumb_cache` LRU storage, async tasks, or disk/IPC I/O.
//! - **Safety**: pure, side-effect-free, zero `unsafe`, zero panicking paths.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    WallpaperItem, WallpaperKind, WallpaperLibraryFilter, WallpaperSource, WallpaperStateFile,
    filter_wallpaper_items,
};

use super::super::tile_widget::FilterChip;

/// Maximum visible scalar values shown for inspector wallpaper title and tooltip.
pub(super) const INSPECTOR_TITLE_MAX_CHARS: usize = 160;
/// Maximum visible scalar values shown for inspector Workshop tags.
pub(super) const INSPECTOR_TAGS_MAX_CHARS: usize = 200;

/// Returns `true` for the canonical 17 Unicode Bidi, zero-width, and BOM format characters
/// that can spoof visual order or hide characters.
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

/// Whitespace-first in-loop bounded Bidi/control sanitizer for untrusted wallpaper titles/tags.
pub(super) fn sanitize_inspector_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut out_chars = 0usize;
    let mut pending_space = false;
    let mut truncated = false;

    for c in raw.chars() {
        // Collapse CR/LF/TAB and non-control whitespace before is_control() so words stay separated
        // while C1 control whitespace like U+0085 is stripped.
        if matches!(c, '\r' | '\n' | '\t') || (!c.is_control() && c.is_whitespace()) {
            if out_chars > 0 {
                pending_space = true;
            }
            continue;
        }
        if is_bidi_format_char(c) || c.is_control() {
            continue;
        }
        let needed = 1 + usize::from(pending_space);
        if out_chars + needed > max_chars {
            truncated = true;
            break;
        }
        if pending_space {
            out.push(' ');
            out_chars += 1;
            pending_space = false;
        }
        out.push(c);
        out_chars += 1;
    }

    if !truncated {
        return out;
    }
    let keep = max_chars.saturating_sub(1);
    while out_chars > keep && out.pop().is_some() {
        out_chars -= 1;
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out.push('…');
    out
}

/// Returns `true` when `key` matches either the item's canonical key or raw media path string.
pub(super) fn key_matches_item(key: &str, item: &WallpaperItem) -> bool {
    item.canonical_key == key || item.media_path.to_string_lossy() == key
}

/// Convert UI chip/favorites/query state into the backend [`WallpaperLibraryFilter`].
pub(super) fn build_library_filter(
    chip: FilterChip,
    favorites_only: bool,
    query: String,
) -> WallpaperLibraryFilter {
    WallpaperLibraryFilter {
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
        favorites_only: favorites_only || chip == FilterChip::FavoritesOnly,
        query,
    }
}

/// Filter `items` using `chip`, `favorites_only`, `query`, and `state.rating_filter`, applying
/// the `Scene` (Scene/Web) and `PlaylistOnly` refinements and the default `All` sort order
/// (favorites first, local before Workshop, then case-insensitive title).
pub(super) fn filter_and_sort_items<'a>(
    items: &'a [WallpaperItem],
    chip: FilterChip,
    favorites_only: bool,
    query: String,
    state: &WallpaperStateFile,
) -> Vec<&'a WallpaperItem> {
    let filter = build_library_filter(chip, favorites_only, query);
    let mut filtered = filter_wallpaper_items(items, &filter, &state.rating_filter);
    if chip == FilterChip::Scene {
        filtered.retain(|i| matches!(i.kind, WallpaperKind::Scene | WallpaperKind::Web));
    }
    if chip == FilterChip::PlaylistOnly {
        filtered.retain(|i| state.is_in_playlist(&i.canonical_key));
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
    filtered
}

/// Keep `current_sel` if it still appears in `filtered`; otherwise fall back to the first
/// visible item's canonical key (or `None` when empty).
pub(super) fn resolve_selection_key(
    filtered: &[&WallpaperItem],
    current_sel: Option<&str>,
) -> Option<String> {
    let still_visible = current_sel.is_some_and(|k| filtered.iter().any(|i| key_matches_item(k, i)));
    if still_visible {
        current_sel.map(str::to_owned)
    } else {
        filtered.first().map(|first| first.canonical_key.clone())
    }
}

pub(super) fn format_hero_badge_text(
    shown: usize,
    total: usize,
    local_total: usize,
    loc: UiLocale,
) -> String {
    match loc {
        UiLocale::ZhCn => format!("显示 {shown} / {total} 项（本地 {local_total}）"),
        UiLocale::EnUs => format!("{shown} / {total} Items ({local_total} Local)"),
    }
}

pub(super) fn format_empty_gallery_message(
    chip: FilterChip,
    playlist_empty: bool,
    query_empty: bool,
    loc: UiLocale,
) -> &'static str {
    if chip == FilterChip::PlaylistOnly && playlist_empty && query_empty {
        tr(
            loc,
            "播放列表当前为空，可在壁纸详情中点击“加入播放列表”。",
            "The rotation playlist is empty. Select any wallpaper to add it to the queue.",
        )
    } else {
        tr(
            loc,
            "当前筛选条件没有匹配的壁纸。",
            "No wallpapers match the current filters.",
        )
    }
}

pub(super) fn format_load_more_label(
    shown_count: usize,
    total_matched: usize,
    loc: UiLocale,
) -> String {
    let remaining = total_matched.saturating_sub(shown_count);
    match loc {
        UiLocale::ZhCn => {
            format!("加载更多（已显示 {shown_count} / {total_matched}，剩余 {remaining} 项）")
        }
        UiLocale::EnUs => {
            format!("Load More ({shown_count} / {total_matched} shown, {remaining} remaining)")
        }
    }
}

pub(super) fn format_inspector_meta_text(
    src_txt: &str,
    asp_txt: &str,
    size_txt: &str,
    loc: UiLocale,
) -> String {
    match loc {
        UiLocale::ZhCn => format!("来源：{src_txt} · {asp_txt} · {size_txt}"),
        UiLocale::EnUs => format!("Source: {src_txt} · {asp_txt} · {size_txt}"),
    }
}

pub(super) fn format_inspector_tags_text(tags_txt: &str, loc: UiLocale) -> String {
    match loc {
        UiLocale::ZhCn => format!("标签：{tags_txt}"),
        UiLocale::EnUs => format!("Tags: {tags_txt}"),
    }
}

pub(super) fn format_rescan_complete_message(
    total_n: usize,
    local_n: usize,
    loc: UiLocale,
) -> String {
    match loc {
        UiLocale::ZhCn => format!("扫描完成：共 {total_n} 项（本地 {local_n} 项）。"),
        UiLocale::EnUs => format!("Scan complete: {total_n} items ({local_n} local)."),
    }
}
