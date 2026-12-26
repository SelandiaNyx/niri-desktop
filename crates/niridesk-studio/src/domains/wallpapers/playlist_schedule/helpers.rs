//! Pure candidate-key collection, badge state sync, and localized copy formatters for
//! Card `"wallpapers-playlist"`.
//!
//! - **What this file owns**: `clamp_audio_volume`, `collect_rotation_candidate_keys`,
//!   `sync_playlist_badges`, `format_playlist_queue_badge`, `format_finish_fallback_hint`,
//!   `format_playlist_badge`, and `format_clear_playlist_confirm`.
//! - **Explicitly does NOT own**: GTK card wiring (`card.rs`) or queue row rendering (`queue_list.rs`).

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{PlaylistOrder, PlaylistTrigger, WallpaperLibraryFilter};

use crate::domains::{BadgeKind, set_badge_state};

/// Rounds and clamps wallpaper audio volume into `0..=100`, falling back to `0` on `NaN`/`±Inf`.
pub(super) fn clamp_audio_volume(raw: f64) -> u8 {
    if raw.is_finite() {
        raw.round().clamp(0.0, 100.0) as u8
    } else {
        0
    }
}

pub(super) fn collect_rotation_candidate_keys(
    library: &[niridesk_sys::WallpaperItem],
    queued: &[niridesk_sys::WallpaperPlaylistEntry],
    rating_filter: &niridesk_sys::WallpaperRatingFilter,
) -> Vec<String> {
    let filtered = niridesk_sys::filter_wallpaper_items(
        library,
        &WallpaperLibraryFilter::default(),
        rating_filter,
    );
    if !queued.is_empty() {
        let mut curated = Vec::with_capacity(queued.len());
        for entry in queued {
            if let Some(it) = filtered.iter().find(|c| {
                c.canonical_key == entry.path || c.media_path.to_string_lossy() == entry.path
            }) {
                curated.push(it.canonical_key.clone());
            }
        }
        if !curated.is_empty() {
            return curated;
        }
    }
    filtered
        .into_iter()
        .map(|i| i.canonical_key.clone())
        .collect()
}

// Three internal call sites (`card.rs` x2, `queue_list.rs`); updates both playlist badges from 8 primitive/label inputs.
#[allow(clippy::too_many_arguments)]
pub(super) fn sync_playlist_badges(
    queue_badge: &gtk4::Label,
    status_badge: &gtk4::Label,
    count: usize,
    enabled: bool,
    trigger: &str,
    minutes: u32,
    order: &str,
    locale: UiLocale,
) {
    set_badge_state(
        queue_badge,
        if count > 0 {
            BadgeKind::Accent
        } else {
            BadgeKind::Neutral
        },
        &format_playlist_queue_badge(count, locale),
    );
    let status_kind = if !enabled {
        BadgeKind::Neutral
    } else if count > 0 {
        BadgeKind::Ok
    } else {
        BadgeKind::Accent
    };
    set_badge_state(
        status_badge,
        status_kind,
        &format_playlist_badge(enabled, trigger, minutes, order, locale),
    );
}

pub(super) fn format_playlist_queue_badge(count: usize, locale: UiLocale) -> String {
    match locale {
        UiLocale::ZhCn => format!("队列 {count} 项"),
        UiLocale::EnUs => format!("{count} Queued"),
    }
}

pub(super) fn format_finish_fallback_hint(minutes: u32, locale: UiLocale) -> String {
    let mins = minutes.max(1);
    match locale {
        UiLocale::ZhCn => format!(
            "视频壁纸将在播放完毕后立即切换下一张；静态图片与动态场景每 {mins} 分钟自动兜底轮换。"
        ),
        UiLocale::EnUs => format!(
            "Video wallpapers advance immediately on playback end; static images and dynamic scenes fall back to every {mins}m."
        ),
    }
}

pub(super) fn format_playlist_badge(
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

pub(super) fn format_clear_playlist_confirm(
    count: usize,
    locale: UiLocale,
) -> (&'static str, String, &'static str) {
    match locale {
        UiLocale::ZhCn => (
            "清空壁纸播放列表",
            format!(
                "确定要移除轮播队列中的全部 {count} 项壁纸吗？仅清空播放列表，不会删除磁盘上的本地壁纸文件。"
            ),
            "确认清空",
        ),
        UiLocale::EnUs => (
            "Clear Wallpaper Playlist",
            format!(
                "Remove all {count} queued wallpapers from the rotation playlist? Wallpaper files on disk will not be deleted."
            ),
            "Clear List",
        ),
    }
}
