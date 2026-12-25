//! Unit tests for shared `surfaces/` lifecycle, monitor selection, tooltip disarm, and weak refs.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{MprisPlaybackStatus, MprisTrackInfo};

use super::mpris_shared::{
    MAX_MPRIS_PLAYER_CHARS, MAX_MPRIS_TITLE_CHARS, sanitize_mpris_labels, sanitize_mpris_text,
};
use super::{
    animate_revealer_open, decode_file_to_rgba_bounded, disarm_window_tooltip_query,
    pixbuf_rows_to_rgba_checked, retire_and_destroy_transient_window,
    select_preferred_monitor_index, trigger_reliable_focus_grab,
};

#[test]
fn preferred_monitor_selection_handles_empty_and_multi_monitor() {
    assert_eq!(select_preferred_monitor_index(&[]), None);
    assert_eq!(
        select_preferred_monitor_index(&[(false, true), (false, false)]),
        None
    );
    assert_eq!(
        select_preferred_monitor_index(&[(false, true), (true, false), (true, true)]),
        Some(2)
    );
    assert_eq!(
        select_preferred_monitor_index(&[(false, true), (true, false)]),
        Some(1)
    );
}

#[test]
fn retire_and_destroy_transient_window_is_safe_offscreen() {
    crate::run_on_gtk_test_thread(|| {
        let win = gtk4::Window::new();
        win.set_decorated(false);
        retire_and_destroy_transient_window(win.clone());
        assert!(!win.can_target());
        assert_eq!(win.opacity(), 0.0);
    });
}

#[test]
fn disarm_window_tooltip_query_clears_targeting_safely_offscreen() {
    crate::run_on_gtk_test_thread(|| {
        let win = gtk4::Window::new();
        win.set_decorated(false);
        assert!(win.can_target());
        disarm_window_tooltip_query(&win);
        assert!(!win.can_target());

        if crate::init_gtk_test_display() {
            win.set_can_target(true);
            WidgetExt::realize(&win);
            disarm_window_tooltip_query(&win);
            assert!(!win.can_target());
            WidgetExt::unrealize(&win);
        }
    });
}

#[test]
fn focus_grab_and_revealer_callbacks_use_weak_refs_without_pinning_widgets() {
    crate::run_on_gtk_test_thread(|| {
        let entry_weak = {
            let entry = gtk4::Entry::new();
            let weak = entry.downgrade();
            let pending = Rc::new(Cell::new(false));
            trigger_reliable_focus_grab(&entry, &pending);
            assert!(pending.get());
            drop(entry);
            weak
        };
        assert!(
            entry_weak.upgrade().is_none(),
            "trigger_reliable_focus_grab must not retain strong refs to target widget"
        );

        let revealer_weak = {
            let revealer = gtk4::Revealer::new();
            let weak = revealer.downgrade();
            let anim_gen = Rc::new(Cell::new(0));
            animate_revealer_open(&revealer, 140, false, &anim_gen);
            assert_eq!(anim_gen.get(), 1);
            drop(revealer);
            weak
        };
        assert!(
            revealer_weak.upgrade().is_none(),
            "animate_revealer_open must not retain strong refs to revealer widget"
        );
    });
}

#[test]
fn pixbuf_rows_to_rgba_checked_handles_all_channel_layouts_and_rejects_invalid() {
    // 1-channel grayscale with padded rowstride (2x2, stride 4)
    assert_eq!(
        pixbuf_rows_to_rgba_checked(&[12, 200, 0, 0, 64, 255, 0, 0], 2, 2, 1, 4),
        Some(vec![
            12, 12, 12, 255, 200, 200, 200, 255, 64, 64, 64, 255, 255, 255, 255, 255,
        ])
    );
    // 2-channel gray+alpha (2x1, stride 4)
    assert_eq!(
        pixbuf_rows_to_rgba_checked(&[42, 128, 250, 0], 2, 1, 2, 4),
        Some(vec![42, 42, 42, 128, 250, 250, 250, 0])
    );
    // 3-channel RGB (1x1)
    assert_eq!(
        pixbuf_rows_to_rgba_checked(&[1, 2, 3], 1, 1, 3, 3),
        Some(vec![1, 2, 3, 255])
    );
    // 4-channel RGBA (1x1)
    assert_eq!(
        pixbuf_rows_to_rgba_checked(&[4, 5, 6, 7], 1, 1, 4, 4),
        Some(vec![4, 5, 6, 7])
    );
    // Reject invalid dimensions, channel counts, short stride, and truncated buffers
    assert_eq!(pixbuf_rows_to_rgba_checked(&[], 0, 1, 3, 0), None);
    assert_eq!(pixbuf_rows_to_rgba_checked(&[], 1, 0, 3, 3), None);
    assert_eq!(pixbuf_rows_to_rgba_checked(&[1], 1, 1, 0, 0), None);
    assert_eq!(pixbuf_rows_to_rgba_checked(&[1, 2, 3, 4, 5], 1, 1, 5, 5), None);
    assert_eq!(pixbuf_rows_to_rgba_checked(&[1, 2, 3], 2, 1, 3, 3), None);
    assert_eq!(pixbuf_rows_to_rgba_checked(&[1, 2], 1, 1, 3, 3), None);
}

#[test]
fn decode_file_to_rgba_bounded_rejects_missing_and_empty_files() {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "niridesk-pixbuf-test-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let missing = dir.join("missing.png");
    let empty = dir.join("empty.png");
    std::fs::write(&empty, b"").unwrap();

    assert_eq!(decode_file_to_rgba_bounded(&missing, 64, 64, 1024), None);
    assert_eq!(decode_file_to_rgba_bounded(&empty, 64, 64, 1024), None);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn mpris_sanitize_strips_bidi_overrides_isolates_marks_and_bom() {
    let spoof = "\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}txt.exe\u{2066}\u{2067}\u{2068}\u{2069}\u{200E}\u{200F}\u{061C}\u{FEFF}";
    assert_eq!(sanitize_mpris_text(spoof, 64), "txt.exe");
    for ch in [
        '\u{061C}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}',
        '\u{202E}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}', '\u{FEFF}',
    ] {
        assert_eq!(sanitize_mpris_text(&format!("A{ch}B"), 16), "AB");
    }
}

#[test]
fn mpris_sanitize_collapses_whitespace_before_controls_and_strips_nuls() {
    let raw = "  \t\nTrack\r\n\t\x0B\x0C\u{0085}\u{00A0}\u{3000}One\x00\x07\x1B\x7FTwo\x00\nThree   ";
    assert_eq!(sanitize_mpris_text(raw, 64), "Track OneTwo Three");
    assert_eq!(sanitize_mpris_text("Alpha\0\n\0Beta", 64), "Alpha Beta");
}

#[test]
fn mpris_sanitize_whitespace_and_bidi_only_fall_back_to_localized_placeholders() {
    let blank = MprisTrackInfo {
        bus_name: "org.mpris.MediaPlayer2.blank".to_string(),
        player_identity: "  \u{202E}\n\t\0\u{FEFF}  ".to_string(),
        title: "\u{2066}\r\n\u{0085}\x00".to_string(),
        artist: "\u{061C}\u{200E}\u{200F}\u{3000}".to_string(),
        album: "   \t\u{2069}  ".to_string(),
        art_url: None,
        status: MprisPlaybackStatus::Playing,
        position_us: 0,
        length_us: None,
    };

    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let labels = sanitize_mpris_labels(&blank, loc);
        assert_eq!(labels.player_identity, "");
        assert!(!labels.player_is_user_content);
        assert!(!labels.title_is_user_content);
        assert!(!labels.artist_is_user_content);
        assert!(!labels.subtitle_is_user_content);
        assert_eq!(labels.title, tr(loc, "未知曲目", "Unknown Track"));
        let expected_player = tr(loc, "未知播放器", "Unknown Player");
        assert_eq!(labels.player_label, expected_player);
        assert_eq!(labels.artist, expected_player);
        assert_eq!(labels.subtitle, expected_player);
        assert_eq!(validate_single_language_copy(loc, &labels.title), Ok(()));
        assert_eq!(validate_single_language_copy(loc, &labels.artist), Ok(()));
        assert_eq!(validate_single_language_copy(loc, &labels.subtitle), Ok(()));
        assert_eq!(
            validate_single_language_copy(loc, &labels.player_label),
            Ok(())
        );
    }

    let mut with_player = blank;
    with_player.player_identity = "  mpv\u{202E}  ".to_string();
    let labels = sanitize_mpris_labels(&with_player, UiLocale::EnUs);
    assert_eq!(labels.player_identity, "mpv");
    assert_eq!(labels.player_label, "mpv");
    assert!(labels.player_is_user_content);
    assert_eq!(labels.title, "mpv");
    assert!(labels.title_is_user_content);
    assert_eq!(labels.artist, "mpv");
    assert!(labels.artist_is_user_content);
    assert_eq!(labels.subtitle, "mpv");
    assert!(labels.subtitle_is_user_content);
}

#[test]
fn mpris_sanitize_cjk_utf8_safe_truncation_and_ellipsis_trimming() {
    assert_eq!(sanitize_mpris_text("夜曲四重奏", 5), "夜曲四重奏");
    assert_eq!(
        sanitize_mpris_text("夜曲四重奏\u{202E}\u{FEFF}   \n", 5),
        "夜曲四重奏"
    );
    let cut = sanitize_mpris_text("夜曲四重奏测试标题", 5);
    assert_eq!(cut, "夜曲四重…");
    assert_eq!(cut.chars().count(), 5);
    let space_cut = sanitize_mpris_text("你好 世界", 4);
    assert_eq!(space_cut, "你好…");
    assert!(!space_cut.contains(" …"));
    assert_eq!(sanitize_mpris_text("夜曲", 1), "…");
    assert_eq!(sanitize_mpris_text("夜曲", 0), "");
    assert_eq!(sanitize_mpris_text("", 10), "");
}

#[test]
fn mpris_labels_bound_oversized_fields_and_sanitize_album_subtitle() {
    let track = MprisTrackInfo {
        bus_name: "org.mpris.MediaPlayer2.test".to_string(),
        player_identity: format!("{}Player\u{202E}", "P".repeat(MAX_MPRIS_PLAYER_CHARS + 10)),
        title: "曲".repeat(MAX_MPRIS_TITLE_CHARS + 50),
        artist: "  Artist\n\u{2066}One\x07  ".to_string(),
        album: "  Album\t\u{FEFF}Two\x00  ".to_string(),
        art_url: None,
        status: MprisPlaybackStatus::Playing,
        position_us: 0,
        length_us: None,
    };
    let labels = sanitize_mpris_labels(&track, UiLocale::EnUs);
    assert_eq!(labels.title.chars().count(), MAX_MPRIS_TITLE_CHARS);
    assert!(labels.title.ends_with('…'));
    assert_eq!(
        labels.player_identity.chars().count(),
        MAX_MPRIS_PLAYER_CHARS
    );
    assert!(labels.player_identity.ends_with('…'));
    assert!(!labels.player_identity.contains('\u{202E}'));
    assert_eq!(labels.artist, "Artist One");
    assert_eq!(labels.subtitle, "Artist One · Album Two");
}
