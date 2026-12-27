//! Unit tests for Card `"wallpapers-playlist"` schedule invariants, queue mutations,
//! candidate filtering, sanitizer hardening, and single-language copy hygiene.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use niridesk_ipc::UiLocale;
use niridesk_sys::wallpaper_engine::pick_next_anti_repeat;
use niridesk_sys::{
    AspectCategory, PlaylistInterval, PlaylistOrder, PlaylistTrigger, WallpaperAudioConfig,
    WallpaperItem, WallpaperKind, WallpaperPlaylistConfig, WallpaperPlaylistEntry,
    WallpaperRatingFilter, WallpaperResolution, WallpaperSource, WallpaperStateFile,
};

use super::RotationOption;
use super::helpers::{
    clamp_audio_volume, collect_rotation_candidate_keys, format_clear_playlist_confirm,
    format_finish_fallback_hint, format_playlist_badge, format_playlist_queue_badge,
};
use super::queue_list::sanitize_queue_display_text;

type DesignLocale = niridesk_design::UiLocale;
type CopyPair = (&'static str, &'static str);
type RotationBadgeCase = (
    bool,
    &'static str,
    u32,
    &'static str,
    &'static str,
    &'static str,
);

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(1);

struct ScopedTempDir {
    path: PathBuf,
}

impl ScopedTempDir {
    fn new(prefix: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let seq = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "niridesk-{prefix}-{}-{nanos}-{seq}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create temp test dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for ScopedTempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

const fn bytes_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

fn to_design_locale(loc: UiLocale) -> DesignLocale {
    match loc {
        UiLocale::ZhCn => DesignLocale::ZhCn,
        UiLocale::EnUs => DesignLocale::EnUs,
    }
}

fn assert_single_lang(loc: UiLocale, text: &str) {
    assert_eq!(
        niridesk_design::validate_single_language_copy(to_design_locale(loc), text),
        Ok(()),
        "single-language violation ({loc:?}): {text:?}"
    );
}

fn mk_item(key: &str, media: &str, source: WallpaperSource, rating: &str) -> WallpaperItem {
    WallpaperItem {
        id: key.to_string(),
        workshop_id: (source == WallpaperSource::SteamWorkshop).then(|| key.to_string()),
        title: key.to_string(),
        kind: WallpaperKind::Video,
        source,
        canonical_key: key.to_string(),
        project_dir: None,
        media_path: PathBuf::from(media),
        preview_path: None,
        tags: Vec::new(),
        resolution: WallpaperResolution::Fhd1080p,
        dimensions: Some((1920, 1080)),
        aspect: AspectCategory::Standard16x9,
        content_rating: rating.to_string(),
        favorite: false,
        file_size_bytes: 1024,
        modified_unix_secs: 1,
    }
}

fn mk_entry(path: &str, mode: &str) -> WallpaperPlaylistEntry {
    WallpaperPlaylistEntry {
        path: path.to_string(),
        mode: mode.to_string(),
    }
}

#[test]
fn const_schedule_interval_order_and_audio_invariants() {
    const { assert!(PlaylistInterval::Min5.minutes() == 5) };
    const { assert!(PlaylistInterval::Min15.minutes() == 15) };
    const { assert!(PlaylistInterval::Min30.minutes() == 30) };
    const { assert!(PlaylistInterval::Hour1.minutes() == 60) };
    const { assert!(PlaylistInterval::CustomMinutes(0).minutes() == 1) };
    const { assert!(PlaylistInterval::CustomMinutes(1).duration_ms() == 60_000) };
    const {
        assert!(PlaylistInterval::CustomMinutes(u32::MAX).duration_ms() == (u32::MAX as u64) * 60_000)
    };
    const { assert!(PlaylistInterval::from_minutes(0).minutes() == 15) };
    const { assert!(matches!(PlaylistInterval::from_minutes(5), PlaylistInterval::Min5)) };
    const { assert!(matches!(PlaylistInterval::from_minutes(15), PlaylistInterval::Min15)) };
    const { assert!(matches!(PlaylistInterval::from_minutes(30), PlaylistInterval::Min30)) };
    const { assert!(matches!(PlaylistInterval::from_minutes(60), PlaylistInterval::Hour1)) };
    const {
        assert!(matches!(
            PlaylistInterval::from_minutes(42),
            PlaylistInterval::CustomMinutes(42)
        ))
    };
    const { assert!(PlaylistInterval::Min5.duration_ms() < PlaylistInterval::Min15.duration_ms()) };
    const { assert!(PlaylistInterval::Min15.duration_ms() < PlaylistInterval::Min30.duration_ms()) };
    const { assert!(PlaylistInterval::Min30.duration_ms() < PlaylistInterval::Hour1.duration_ms()) };
    const { assert!(bytes_eq(PlaylistOrder::Sequential.as_legacy_str().as_bytes(), b"sequential")) };
    const { assert!(bytes_eq(PlaylistOrder::Shuffle.as_legacy_str().as_bytes(), b"random")) };
    const { assert!(bytes_eq(PlaylistTrigger::Timer.as_legacy_str().as_bytes(), b"timer")) };
    const { assert!(bytes_eq(PlaylistTrigger::Finished.as_legacy_str().as_bytes(), b"finished")) };
    const {
        assert!(
            WallpaperAudioConfig {
                muted: true,
                volume: 255
            }
            .clamped_volume()
                == 100
        )
    };
    const {
        assert!(
            WallpaperAudioConfig {
                muted: false,
                volume: 0
            }
            .clamped_volume()
                == 0
        )
    };
    const { assert!(std::mem::size_of::<RotationOption>() <= 16) };
}

#[test]
fn playlist_toggle_single_source_and_badges_work_in_both_locales() {
    let mut st = WallpaperStateFile::default();
    assert!(!st.is_in_playlist("virtual/a.mp4"));
    assert_eq!(format_playlist_queue_badge(0, UiLocale::ZhCn), "队列 0 项");
    assert_eq!(format_playlist_queue_badge(0, UiLocale::EnUs), "0 Queued");

    assert!(st.toggle_playlist_item("virtual/a.mp4", "live"));
    assert!(st.is_in_playlist("virtual/a.mp4"));
    assert_eq!(
        format_playlist_queue_badge(st.playlist.items.len(), UiLocale::ZhCn),
        "队列 1 项"
    );
    assert_eq!(
        format_playlist_queue_badge(st.playlist.items.len(), UiLocale::EnUs),
        "1 Queued"
    );

    assert!(!st.toggle_playlist_item("virtual/a.mp4", "live"));
    assert!(!st.is_in_playlist("virtual/a.mp4"));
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
fn playlist_queue_reorder_remove_undo_and_bounds_invariants() {
    let mut st = WallpaperStateFile::default();
    assert!(!st.move_playlist_item(0, 0));
    assert!(!st.move_playlist_item(0, 1));
    assert!(!st.remove_playlist_item_at(0));

    assert!(st.toggle_playlist_item("wall/alpha", "live"));
    assert!(st.toggle_playlist_item("wall/beta", "preview"));
    assert!(st.toggle_playlist_item("wall/gamma", "live"));
    assert!(!st.move_playlist_item(1, 1));
    assert!(!st.move_playlist_item(3, 0));
    assert!(!st.move_playlist_item(0, 3));

    assert!(st.move_playlist_item(2, 0));
    assert_eq!(
        st.playlist.items.iter().map(|e| e.path.as_str()).collect::<Vec<_>>(),
        vec!["wall/gamma", "wall/alpha", "wall/beta"]
    );
    assert!(st.move_playlist_item(0, 1));
    assert_eq!(
        st.playlist.items.iter().map(|e| e.path.as_str()).collect::<Vec<_>>(),
        vec!["wall/alpha", "wall/gamma", "wall/beta"]
    );

    // Simulate queue_list Remove + clamped Undo re-insert without duplication.
    let removed = st.playlist.items[1].clone();
    assert!(st.remove_playlist_item_at(1));
    assert!(!st.remove_playlist_item_at(2));
    assert_eq!(st.playlist.items.len(), 2);
    let pos = 99.min(st.playlist.items.len());
    if !st.playlist.items.iter().any(|x| x.path == removed.path) {
        st.playlist.items.insert(pos, removed.clone());
    }
    assert_eq!(st.playlist.items[2], removed);

    // Clearing items preserves schedule preferences and recent history.
    st.playlist.enabled = true;
    st.playlist.trigger = PlaylistTrigger::Finished.as_legacy_str().to_string();
    st.playlist.minutes = 30;
    st.playlist.order = PlaylistOrder::Shuffle.as_legacy_str().to_string();
    st.playlist.push_recent_history("wall/alpha", 32);
    assert!(st.playlist.is_finite_playback());
    st.clear_playlist_items();
    assert!(st.playlist.items.is_empty());
    assert!(st.playlist.enabled);
    assert!(st.playlist.is_finite_playback());
    assert_eq!(st.playlist.minutes, 30);
    assert_eq!(st.playlist.recent_history, vec!["wall/alpha"]);
}

#[test]
fn playlist_badge_matrix_covers_triggers_orders_and_single_language_copy() {
    let cases: [RotationBadgeCase; 10] = [
        (false, "finished", 0, "shuffle", "轮播：已关闭", "Rotation: Off"),
        (true, "timer", 0, "sequential", "每 1 分钟 · 顺序播放", "Every 1m · Sequential"),
        (true, "timer", 5, "random", "每 5 分钟 · 随机顺序", "Every 5m · Shuffle"),
        (true, "timer", 60, " SHUFFLE ", "每 60 分钟 · 随机顺序", "Every 60m · Shuffle"),
        (true, "timer", u32::MAX, "unknown", "每 4294967295 分钟 · 顺序播放", "Every 4294967295m · Sequential"),
        (true, "finished", 15, "sequential", "播完切换 · 顺序播放", "On Finish · Sequential"),
        (true, "eof", 15, "shuffle", "播完切换 · 随机顺序", "On Finish · Shuffle"),
        (true, "playback_end", 15, "random", "播完切换 · 随机顺序", "On Finish · Shuffle"),
        (true, "  AFTER_PLAYBACK ", 15, "seq", "播完切换 · 顺序播放", "On Finish · Sequential"),
        (true, "bogus", 15, "shuffle", "每 15 分钟 · 随机顺序", "Every 15m · Shuffle"),
    ];
    for (enabled, trigger, mins, order, exp_zh, exp_en) in cases {
        let zh = format_playlist_badge(enabled, trigger, mins, order, UiLocale::ZhCn);
        let en = format_playlist_badge(enabled, trigger, mins, order, UiLocale::EnUs);
        assert_eq!(zh, exp_zh);
        assert_eq!(en, exp_en);
        assert_single_lang(UiLocale::ZhCn, &zh);
        assert_single_lang(UiLocale::EnUs, &en);
    }

    for count in [0, 1, 999] {
        assert_single_lang(UiLocale::ZhCn, &format_playlist_queue_badge(count, UiLocale::ZhCn));
        assert_single_lang(UiLocale::EnUs, &format_playlist_queue_badge(count, UiLocale::EnUs));
    }
    for mins in [0, 1, 15, u32::MAX] {
        let zh = format_finish_fallback_hint(mins, UiLocale::ZhCn);
        let en = format_finish_fallback_hint(mins, UiLocale::EnUs);
        let expected_mins = mins.max(1).to_string();
        assert!(zh.contains(&expected_mins));
        assert!(en.contains(&format!("every {expected_mins}m")));
        assert_single_lang(UiLocale::ZhCn, &zh);
        assert_single_lang(UiLocale::EnUs, &en);
    }
}

#[test]
fn clear_playlist_confirm_copy_is_strictly_single_language() {
    for count in [0, 1, 4, 1024] {
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let (heading, body, accept) = format_clear_playlist_confirm(count, loc);
            assert!(body.contains(&count.to_string()));
            assert_single_lang(loc, heading);
            assert_single_lang(loc, &body);
            assert_single_lang(loc, accept);
        }
    }
}

#[test]
fn anti_repeat_and_next_now_copy_is_strictly_single_language() {
    let pairs: [CopyPair; 19] = [
        ("壁纸轮播队列与定时策略", "Playlist Queue & Rotation Schedule"),
        ("立即换下一张", "Next Now"),
        (
            "按当前顺序或智能防重随机策略立即切换下一张壁纸",
            "Advance immediately to the next wallpaper using the active rotation or anti-repeat shuffle policy",
        ),
        ("清空播放列表", "Clear Playlist"),
        ("自动轮播方式", "Rotation Mode"),
        ("关闭", "Off"),
        ("播完", "On Finish"),
        ("随机轮播顺序", "Shuffle Order"),
        ("防重随机", "Anti-Repeat"),
        ("智能防重随机", "Anti-Repeat Shuffle"),
        (
            "使用洗牌袋算法在全部轮播候选播放一遍后再重洗，避免连续重复",
            "Use a Fisher-Yates shuffle deck so every candidate plays once before reshuffling with zero back-to-back repeats",
        ),
        ("壁纸音频音量", "Wallpaper Audio Volume"),
        ("静音", "Mute"),
        ("轮播播放队列", "Curated Playlist Queue"),
        ("前往壁纸画廊添加", "Add from Gallery"),
        ("已切换到下一张壁纸。", "Switched to the next wallpaper."),
        ("当前没有可切换的候选壁纸。", "No candidate wallpapers available to switch."),
        (
            "桌面守护进程未响应，未能切换壁纸。",
            "Shell daemon unreachable; could not switch wallpaper.",
        ),
        ("已清空壁纸播放列表。", "Cleared wallpaper playlist."),
    ];
    for (zh, en) in pairs {
        assert_single_lang(UiLocale::ZhCn, zh);
        assert_single_lang(UiLocale::EnUs, en);
    }
}

#[test]
fn collect_rotation_candidate_keys_honors_queue_order_and_rating_filter() {
    let library = vec![
        mk_item("local/a", "virtual/local_a.mp4", WallpaperSource::Local, "mature"),
        mk_item("ws/e", "virtual/ws_e.mp4", WallpaperSource::SteamWorkshop, "everyone"),
        mk_item("ws/q", "virtual/ws_q.mp4", WallpaperSource::SteamWorkshop, "questionable"),
        mk_item("ws/m", "virtual/ws_m.mp4", WallpaperSource::SteamWorkshop, "mature"),
    ];
    let strict_filter = WallpaperRatingFilter {
        everyone: true,
        questionable: false,
        mature: false,
        unrated: true,
    };

    // Empty queue falls back to filtered library; local items are never hidden by rating filter.
    assert_eq!(
        collect_rotation_candidate_keys(&library, &[], &strict_filter),
        vec!["local/a", "ws/e"]
    );

    // Curated queue preserves explicit order and matches either canonical_key or media_path.
    let queued = vec![
        mk_entry("virtual/ws_e.mp4", "live"),
        mk_entry("ws/m", "live"),
        mk_entry("local/a", "preview"),
        mk_entry("missing/gone", "live"),
    ];
    let curated = collect_rotation_candidate_keys(&library, &queued, &strict_filter);
    assert_eq!(curated, vec!["ws/e", "local/a"]);

    // When every curated item is filtered out, falls back to the filtered library.
    let only_filtered = vec![mk_entry("ws/q", "live"), mk_entry("ws/m", "live")];
    assert_eq!(
        collect_rotation_candidate_keys(&library, &only_filtered, &strict_filter),
        vec!["local/a", "ws/e"]
    );

    // Empty library yields empty candidates regardless of queue contents.
    assert!(collect_rotation_candidate_keys(&[], &queued, &strict_filter).is_empty());

    // Anti-repeat walk over 3 curated candidates visits every item before repeating.
    let deck = vec!["a".to_string(), "b".to_string(), "c".to_string()];
    let mut cfg = WallpaperPlaylistConfig::default();
    let mut cur: Option<String> = None;
    let mut seen = Vec::new();
    for step in 0..3 {
        let next = pick_next_anti_repeat(&deck, cur.as_deref(), &cfg.recent_history, 0x1234 + step)
            .expect("non-empty deck must pick");
        assert_ne!(cur.as_deref(), Some(next.as_str()));
        cfg.push_recent_history(&next, 32);
        seen.push(next.clone());
        cur = Some(next);
    }
    seen.sort();
    assert_eq!(seen, deck);
}

#[test]
fn recent_history_ring_deduplicates_skips_invalid_and_caps_at_256() {
    let mut cfg = WallpaperPlaylistConfig::default();
    cfg.push_recent_history("", 8);
    cfg.push_recent_history("   ", 8);
    cfg.push_recent_history("bad\0key", 8);
    cfg.push_recent_history("valid/a", 0);
    assert!(cfg.recent_history.is_empty());

    cfg.push_recent_history("  valid/a  ", 3);
    cfg.push_recent_history("valid/a", 3);
    cfg.push_recent_history("valid/b", 3);
    cfg.push_recent_history("valid/a", 3);
    cfg.push_recent_history("valid/c", 3);
    assert_eq!(cfg.recent_history, vec!["valid/b", "valid/a", "valid/c"]);

    for i in 0..300 {
        cfg.push_recent_history(&format!("wall/{i}"), usize::MAX);
    }
    assert_eq!(cfg.recent_history.len(), 256);
    assert_eq!(cfg.recent_history.first().map(String::as_str), Some("wall/44"));
    assert_eq!(cfg.recent_history.last().map(String::as_str), Some("wall/299"));
}

#[test]
fn sanitize_queue_display_text_strips_17_bidi_c0_c1_and_bounds_scalars() {
    let mut hostile = String::from("  \t\r\nalpha");
    for ch in ALL_17_BIDI_CHARS {
        hostile.push(ch);
    }
    // `sanitize_queue_display_text` delegates to `domains::sanitize::sanitize_single_line`,
    // so C1 control whitespace U+0085 collapses to `' '` while non-whitespace controls are stripped.
    hostile.push_str("\u{0000}\u{0007}\u{001B}\u{007F}\u{0085}\u{009F}beta");
    hostile.push_str("\r\n\t\u{00A0}\u{200A}\u{2028}\u{2029}\u{3000}gamma  ");
    assert_eq!(sanitize_queue_display_text(&hostile, 64), "alpha beta gamma");

    // Empty, zero cap, invisible-only, and single-char boundary cases.
    assert_eq!(sanitize_queue_display_text("", 16), "");
    assert_eq!(sanitize_queue_display_text("abc", 0), "");
    assert_eq!(sanitize_queue_display_text(" \r\n\t\x07\u{0085}\u{202E}\u{FEFF} ", 16), "");
    assert_eq!(sanitize_queue_display_text("a", 1), "a");
    assert_eq!(sanitize_queue_display_text("ab", 1), "…");

    // Scalar-safe truncation trims trailing space before ellipsis and respects pending_space.
    assert_eq!(sanitize_queue_display_text("alpha beta", 7), "alpha…");
    assert_eq!(sanitize_queue_display_text("alpha beta", 6), "alpha…");
    assert_eq!(sanitize_queue_display_text("你好世界测试", 4), "你好世…");
    assert_eq!(sanitize_queue_display_text("alpha \x07", 5), "alpha");

    // Verify canonical 160 / 512 display ceilings never split UTF-8 scalars.
    let long_cjk = "壁纸标题".repeat(60);
    let titled = sanitize_queue_display_text(&long_cjk, 160);
    assert_eq!(titled.chars().count(), 160);
    assert!(titled.ends_with('…'));
    let tooltip = sanitize_queue_display_text(&"path/段".repeat(120), 512);
    assert_eq!(tooltip.chars().count(), 512);
    assert!(tooltip.ends_with('…'));
}

#[test]
fn playlist_config_serde_defaults_and_raii_file_roundtrip() {
    let from_empty: WallpaperPlaylistConfig =
        serde_json::from_str("{}").expect("empty playlist json parses");
    assert_eq!(from_empty, WallpaperPlaylistConfig::default());
    let empty_json = serde_json::to_string(&from_empty).expect("serialize default");
    assert!(!empty_json.contains("recent_history"));

    let tmp = ScopedTempDir::new("playlist-cfg-rt");
    let file_path = tmp.path().join("playlist.json");
    let cfg = WallpaperPlaylistConfig {
        enabled: true,
        trigger: "eof".to_string(),
        minutes: 45,
        order: "random".to_string(),
        anti_repeat: false,
        recent_history: vec!["wall/一".to_string(), "wall/二".to_string()],
        items: vec![mk_entry("wall/一", "live")],
    };
    let raw = serde_json::to_string_pretty(&cfg).expect("serialize playlist");
    fs::write(&file_path, raw).expect("write playlist json");
    let restored: WallpaperPlaylistConfig =
        serde_json::from_str(&fs::read_to_string(&file_path).expect("read playlist json"))
            .expect("deserialize playlist");
    assert_eq!(restored, cfg);
    assert_eq!(restored.trigger_mode(), PlaylistTrigger::Finished);
    assert!(restored.is_finite_playback());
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
    assert_eq!(clamp_audio_volume(f64::MIN_POSITIVE), 0);
    assert_eq!(clamp_audio_volume(-0.49), 0);
    assert_eq!(clamp_audio_volume(100.49), 100);
    assert_eq!(
        WallpaperAudioConfig {
            muted: false,
            volume: 175
        }
        .clamped_volume(),
        100
    );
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
