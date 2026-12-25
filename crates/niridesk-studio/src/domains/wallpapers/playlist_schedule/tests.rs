//! Unit tests for Card `"wallpapers-playlist"` badges and single-language copy hygiene.

use niridesk_ipc::UiLocale;
use niridesk_sys::WallpaperStateFile;

use super::helpers::{
    clamp_audio_volume, format_clear_playlist_confirm, format_finish_fallback_hint,
    format_playlist_badge, format_playlist_queue_badge,
};

#[test]
fn playlist_toggle_single_source_and_badges_work_in_both_locales() {
    let mut st = WallpaperStateFile::default();
    assert!(!st.is_in_playlist("/tmp/a.mp4"));
    assert_eq!(format_playlist_queue_badge(0, UiLocale::ZhCn), "队列 0 项");
    assert_eq!(format_playlist_queue_badge(0, UiLocale::EnUs), "0 Queued");

    assert!(st.toggle_playlist_item("/tmp/a.mp4", "live"));
    assert!(st.is_in_playlist("/tmp/a.mp4"));
    assert_eq!(
        format_playlist_queue_badge(st.playlist.items.len(), UiLocale::ZhCn),
        "队列 1 项"
    );
    assert_eq!(
        format_playlist_queue_badge(st.playlist.items.len(), UiLocale::EnUs),
        "1 Queued"
    );

    assert!(!st.toggle_playlist_item("/tmp/a.mp4", "live"));
    assert!(!st.is_in_playlist("/tmp/a.mp4"));
    assert!(st.playlist.items.is_empty());

    let off_zh = format_playlist_badge(false, "timer", 15, "sequential", UiLocale::ZhCn);
    assert_eq!(off_zh, "轮播：已关闭");
    let fin_en = format_playlist_badge(true, "finished", 15, "shuffle", UiLocale::EnUs);
    assert_eq!(fin_en, "On Finish · Shuffle");
    let min_zh = format_playlist_badge(true, "timer", 30, "sequential", UiLocale::ZhCn);
    assert_eq!(min_zh, "每 30 分钟 · 顺序播放");
    assert!(format_finish_fallback_hint(15, UiLocale::ZhCn).contains("15 分钟"));
    assert!(format_finish_fallback_hint(0, UiLocale::EnUs).contains("every 1m"));
}

#[test]
fn clear_playlist_confirm_copy_is_strictly_single_language() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = match loc {
            UiLocale::ZhCn => niridesk_design::UiLocale::ZhCn,
            UiLocale::EnUs => niridesk_design::UiLocale::EnUs,
        };
        let (heading, body, accept) = format_clear_playlist_confirm(4, loc);
        assert_eq!(
            niridesk_design::validate_single_language_copy(d_loc, heading),
            Ok(())
        );
        assert_eq!(
            niridesk_design::validate_single_language_copy(d_loc, &body),
            Ok(())
        );
        assert_eq!(
            niridesk_design::validate_single_language_copy(d_loc, accept),
            Ok(())
        );
    }
}

#[test]
fn anti_repeat_and_next_now_copy_is_strictly_single_language() {
    let pairs = [
        ("立即换下一张", "Next Now"),
        (
            "按当前顺序或智能防重随机策略立即切换下一张壁纸",
            "Advance immediately to the next wallpaper using the active rotation or anti-repeat shuffle policy",
        ),
        ("智能防重随机", "Anti-Repeat Shuffle"),
        (
            "使用洗牌袋算法在全部轮播候选播放一遍后再重洗，避免连续重复",
            "Use a Fisher-Yates shuffle deck so every candidate plays once before reshuffling with zero back-to-back repeats",
        ),
        ("已切换到下一张壁纸。", "Switched to the next wallpaper."),
        (
            "当前没有可切换的候选壁纸。",
            "No candidate wallpapers available to switch.",
        ),
        (
            "桌面守护进程未响应，未能切换壁纸。",
            "Shell daemon unreachable; could not switch wallpaper.",
        ),
    ];
    for (zh, en) in pairs {
        assert_eq!(
            niridesk_design::validate_single_language_copy(niridesk_design::UiLocale::ZhCn, zh),
            Ok(()),
            "zh copy rejected: {zh}"
        );
        assert_eq!(
            niridesk_design::validate_single_language_copy(niridesk_design::UiLocale::EnUs, en),
            Ok(()),
            "en copy rejected: {en}"
        );
    }
}

#[test]
fn audio_volume_clamps_bounds_and_rejects_non_finite() {
    assert_eq!(clamp_audio_volume(f64::NAN), 0);
    assert_eq!(clamp_audio_volume(f64::INFINITY), 0);
    assert_eq!(clamp_audio_volume(f64::NEG_INFINITY), 0);
    assert_eq!(clamp_audio_volume(-15.6), 0);
    assert_eq!(clamp_audio_volume(140.2), 100);
    assert_eq!(clamp_audio_volume(63.4), 63);
    assert_eq!(clamp_audio_volume(63.5), 64);
}

#[test]
fn audio_volume_sweep_stays_within_u8_percent_bounds() {
    let inputs = [
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::MIN,
        f64::MAX,
        -0.0,
        0.0,
        0.4,
        0.5,
        99.4,
        99.5,
        100.0,
    ];
    for raw in inputs {
        let vol = clamp_audio_volume(raw);
        assert!(vol <= 100, "volume out of bounds for {raw}: {vol}");
    }
}
