//! Unit tests for shared `surfaces/` lifecycle, monitor selection, tooltip disarm, weak refs,
//! checked RGBA pixel conversion, rail exclusive zone, MPRIS sanitization/formatting, and art path
//! validation.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use gtk4::prelude::*;
use niridesk_design::{CornerProfile, tr, validate_single_language_copy};
use niridesk_ipc::{RailStyle, UiLocale};
use niridesk_sys::{MprisPlaybackStatus, MprisTrackInfo};

use super::mpris_shared::{
    MAX_MPRIS_ALBUM_CHARS, MAX_MPRIS_ARTIST_CHARS, MAX_MPRIS_PLAYER_CHARS, MAX_MPRIS_TITLE_CHARS,
    format_mpris_elapsed_total, format_mpris_time_us, sanitize_mpris_labels, sanitize_mpris_text,
    validate_local_art_path,
};
use super::{
    animate_revealer_open, compute_rail_exclusive_zone_px, decode_file_to_rgba_bounded,
    disarm_window_tooltip_query, pixbuf_rows_to_rgba_checked, retire_and_destroy_transient_window,
    select_preferred_monitor_index, trigger_reliable_focus_grab,
};

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// All 18 non-control, non-ASCII Unicode whitespace code points (`char::is_whitespace()` minus
/// the 6 control-whitespace chars `\t`/`\n`/`\x0B`/`\x0C`/`\r`/`\u{0085}` and ASCII `' '`).
const ALL_18_UNICODE_WS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(tag: &str) -> Self {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "niridesk-surfaces-{tag}-{}-{seq}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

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
    assert_eq!(select_preferred_monitor_index(&[(true, true)]), Some(0));
    assert_eq!(select_preferred_monitor_index(&[(true, false)]), Some(0));
    assert_eq!(select_preferred_monitor_index(&[(false, false)]), None);
    assert_eq!(
        select_preferred_monitor_index(&[(true, false), (true, true), (true, true)]),
        Some(1)
    );
}

#[test]
fn compute_rail_exclusive_zone_clamps_negatives_and_saturates() {
    assert_eq!(
        compute_rail_exclusive_zone_px(false, RailStyle::FloatingIslands, CornerProfile::SoftTactile, 56, 12),
        0
    );
    assert_eq!(
        compute_rail_exclusive_zone_px(true, RailStyle::FloatingIslands, CornerProfile::ArchitecturalCrisp, 56, 12),
        68
    );
    assert_eq!(
        compute_rail_exclusive_zone_px(true, RailStyle::UnifiedSpine, CornerProfile::SoftTactile, 56, 12),
        64
    );
    assert_eq!(
        compute_rail_exclusive_zone_px(true, RailStyle::UnifiedSpine, CornerProfile::ArchitecturalCrisp, 56, 12),
        56
    );
    assert_eq!(
        compute_rail_exclusive_zone_px(true, RailStyle::FloatingIslands, CornerProfile::ArchitecturalCrisp, -10, -20),
        0
    );
    assert_eq!(
        compute_rail_exclusive_zone_px(true, RailStyle::FloatingIslands, CornerProfile::ArchitecturalCrisp, i32::MAX, 100),
        i32::MAX
    );
    assert_eq!(
        compute_rail_exclusive_zone_px(true, RailStyle::UnifiedSpine, CornerProfile::SoftTactile, i32::MAX, 0),
        i32::MAX
    );
}

#[test]
fn retire_and_destroy_transient_window_is_safe_offscreen() {
    crate::run_on_gtk_test_thread(|| {
        // Even an unrealized GtkWindow needs a default GdkDisplay.
        if !crate::init_gtk_test_display() {
            return;
        }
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
        // Even an unrealized GtkWindow needs a default GdkDisplay.
        if !crate::init_gtk_test_display() {
            return;
        }
        let win = gtk4::Window::new();
        win.set_decorated(false);
        assert!(win.can_target());
        disarm_window_tooltip_query(&win);
        assert!(!win.can_target());

        win.set_can_target(true);
        WidgetExt::realize(&win);
        disarm_window_tooltip_query(&win);
        assert!(!win.can_target());
        WidgetExt::unrealize(&win);
    });
}

#[test]
fn retrying_layer_focus_preserves_an_in_progress_query_and_caret() {
    crate::run_on_gtk_test_thread(|| {
        if !crate::init_gtk_test_display() {
            return;
        }
        let win = gtk4::Window::new();
        let entry = gtk4::Entry::new();
        win.set_child(Some(&entry));
        entry.set_text("> output");
        entry.set_position(4);
        let pending = Rc::new(Cell::new(false));
        trigger_reliable_focus_grab(&entry, &pending);
        trigger_reliable_focus_grab(&entry, &pending);
        assert_eq!(entry.selection_bounds(), None);
        assert_eq!(entry.position(), 4);
        win.destroy();
    });
}

#[test]
fn focus_grab_and_revealer_callbacks_use_weak_refs_without_pinning_widgets() {
    crate::run_on_gtk_test_thread(|| {
        if !crate::init_gtk_test_display() {
            return;
        }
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
        pixbuf_rows_to_rgba_checked(&[12, 200, 0xEE, 0xEE, 64, 255, 0xEE, 0xEE], 2, 2, 1, 4),
        Some(vec![
            12, 12, 12, 255, 200, 200, 200, 255, 64, 64, 64, 255, 255, 255, 255, 255,
        ])
    );
    // 2-channel gray+alpha with padded rowstride (2x2, stride 6)
    assert_eq!(
        pixbuf_rows_to_rgba_checked(
            &[42, 128, 250, 0, 99, 99, 10, 20, 30, 40],
            2,
            2,
            2,
            6
        ),
        Some(vec![
            42, 42, 42, 128, 250, 250, 250, 0, 10, 10, 10, 20, 30, 30, 30, 40,
        ])
    );
    // 3-channel RGB with padded rowstride (2x2, stride 8)
    assert_eq!(
        pixbuf_rows_to_rgba_checked(
            &[1, 2, 3, 4, 5, 6, 99, 99, 7, 8, 9, 10, 11, 12],
            2,
            2,
            3,
            8
        ),
        Some(vec![
            1, 2, 3, 255, 4, 5, 6, 255, 7, 8, 9, 255, 10, 11, 12, 255,
        ])
    );
    // 4-channel RGBA with padded rowstride (1x2, stride 6) — last row needs only row_bytes (4)
    assert_eq!(
        pixbuf_rows_to_rgba_checked(&[4, 5, 6, 7, 99, 99, 8, 9, 10, 11], 1, 2, 4, 6),
        Some(vec![4, 5, 6, 7, 8, 9, 10, 11])
    );
    // Reject invalid dimensions, channel counts, short stride, truncated buffers, and overflow
    assert_eq!(pixbuf_rows_to_rgba_checked(&[], 0, 1, 3, 0), None);
    assert_eq!(pixbuf_rows_to_rgba_checked(&[], 1, 0, 3, 3), None);
    assert_eq!(pixbuf_rows_to_rgba_checked(&[1], 1, 1, 0, 0), None);
    assert_eq!(pixbuf_rows_to_rgba_checked(&[1, 2, 3, 4, 5], 1, 1, 5, 5), None);
    assert_eq!(pixbuf_rows_to_rgba_checked(&[1], 1, 1, usize::MAX, 1), None);
    assert_eq!(pixbuf_rows_to_rgba_checked(&[1, 2, 3], 2, 1, 3, 5), None);
    assert_eq!(pixbuf_rows_to_rgba_checked(&[1, 2, 3, 4], 2, 1, 2, 3), None);
    assert_eq!(pixbuf_rows_to_rgba_checked(&[1, 2, 3, 4], 1, 1, 4, 3), None);
    assert_eq!(pixbuf_rows_to_rgba_checked(&[4, 5, 6, 7, 99, 99, 8, 9, 10], 1, 2, 4, 6), None);
    assert_eq!(pixbuf_rows_to_rgba_checked(&[1, 2], 1, 1, 3, 3), None);
    assert_eq!(pixbuf_rows_to_rgba_checked(&[], usize::MAX, 1, 4, usize::MAX), None);
    assert_eq!(pixbuf_rows_to_rgba_checked(&[], (usize::MAX / 2) + 1, 2, 2, 4), None);
    assert_eq!(pixbuf_rows_to_rgba_checked(&[], 1, 2, 1, usize::MAX), None);
}

#[test]
fn decode_file_to_rgba_bounded_rejects_missing_empty_corrupt_dir_and_cap() {
    let dir = TempDirGuard::new("pixbuf");
    let missing = dir.0.join("missing.png");
    let empty = dir.0.join("empty.png");
    let corrupt = dir.0.join("corrupt.png");
    std::fs::write(&empty, b"").expect("write empty");
    std::fs::write(&corrupt, b"not-a-valid-image-payload").expect("write corrupt");

    assert_eq!(decode_file_to_rgba_bounded(&missing, 64, 64, 1024), None);
    assert_eq!(decode_file_to_rgba_bounded(&empty, 64, 64, 1024), None);
    assert_eq!(decode_file_to_rgba_bounded(&corrupt, 64, 64, 1024), None);
    assert_eq!(decode_file_to_rgba_bounded(&corrupt, 64, 64, 0), None);
    assert_eq!(decode_file_to_rgba_bounded(&dir.0, 64, 64, 1024), None);

    // Valid 1x1 PPM rejected when max_bytes is one byte short of file length.
    let ppm = b"P6\n1 1\n255\n\x00\xff\x00";
    let valid = dir.0.join("one.ppm");
    std::fs::write(&valid, ppm).expect("write ppm");
    assert_eq!(
        decode_file_to_rgba_bounded(&valid, 16, 16, (ppm.len() - 1) as u64),
        None
    );
    assert!(decode_file_to_rgba_bounded(&valid, 16, 16, ppm.len() as u64).is_some());
}

#[test]
fn mpris_sanitize_strips_all_17_bidi_65_controls_and_collapses_18_unicode_ws() {
    let spoof = "\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}txt.exe\u{2066}\u{2067}\u{2068}\u{2069}\u{200E}\u{200F}\u{061C}\u{FEFF}";
    assert_eq!(sanitize_mpris_text(spoof, 64), "txt.exe");
    for ch in ALL_17_BIDI {
        assert_eq!(sanitize_mpris_text(&format!("A{ch}B"), 16), "AB", "bidi {ch:?}");
        assert_eq!(sanitize_mpris_text(&ch.to_string(), 16), "", "bidi-only {ch:?}");
    }

    let controls: Vec<char> = ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
        .collect();
    assert_eq!(controls.len(), 65);
    for ch in controls {
        let expected = if matches!(
            ch,
            '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}'
        ) {
            "A B"
        } else {
            "AB"
        };
        assert_eq!(sanitize_mpris_text(&format!("A{ch}B"), 16), expected, "ctrl {ch:?}");
    }

    assert_eq!(ALL_18_UNICODE_WS.len(), 18);
    for ws in ALL_18_UNICODE_WS {
        assert!(ws.is_whitespace() && !ws.is_control(), "ws {ws:?}");
        assert_eq!(sanitize_mpris_text(&format!("A{ws}{ws}B"), 16), "A B", "ws {ws:?}");
        assert_eq!(sanitize_mpris_text(&ws.to_string(), 16), "", "ws-only {ws:?}");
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

    let mut with_player = blank.clone();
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

    // Album-only subtitle without artist
    let mut album_only = blank.clone();
    album_only.album = "  Night\tDrive\u{202E}  ".to_string();
    let labels = sanitize_mpris_labels(&album_only, UiLocale::ZhCn);
    assert_eq!(labels.subtitle, "Night Drive");
    assert!(labels.subtitle_is_user_content);
    assert!(!labels.artist_is_user_content);
    assert_eq!(validate_single_language_copy(UiLocale::ZhCn, &labels.artist), Ok(()));

    // Artist-only subtitle without album
    let mut artist_only = blank;
    artist_only.artist = "  Solo\nArtist  ".to_string();
    let labels = sanitize_mpris_labels(&artist_only, UiLocale::EnUs);
    assert_eq!(labels.artist, "Solo Artist");
    assert_eq!(labels.subtitle, "Solo Artist");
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
    assert_eq!(labels.player_identity.chars().count(), MAX_MPRIS_PLAYER_CHARS);
    assert!(labels.player_identity.ends_with('…'));
    assert!(!labels.player_identity.contains('\u{202E}'));
    assert_eq!(labels.artist, "Artist One");
    assert_eq!(labels.subtitle, "Artist One · Album Two");

    // Oversized artist and album both bounded individually before joining subtitle
    let long_meta = MprisTrackInfo {
        artist: "A".repeat(MAX_MPRIS_ARTIST_CHARS + 20),
        album: "B".repeat(MAX_MPRIS_ALBUM_CHARS + 20),
        ..track
    };
    let labels = sanitize_mpris_labels(&long_meta, UiLocale::EnUs);
    assert_eq!(labels.artist.chars().count(), MAX_MPRIS_ARTIST_CHARS);
    assert!(labels.artist.ends_with('…'));
    assert_eq!(
        labels.subtitle.chars().count(),
        MAX_MPRIS_ARTIST_CHARS + 3 + MAX_MPRIS_ALBUM_CHARS
    );
}

#[test]
fn mpris_time_formatting_clamps_negatives_and_saturates_extremes() {
    assert_eq!(format_mpris_time_us(i64::MIN), "00:00");
    assert_eq!(format_mpris_time_us(-1), "00:00");
    assert_eq!(format_mpris_time_us(0), "00:00");
    assert_eq!(format_mpris_time_us(999_999), "00:00");
    assert_eq!(format_mpris_time_us(1_000_000), "00:01");
    assert_eq!(format_mpris_time_us(59_999_999), "00:59");
    assert_eq!(format_mpris_time_us(60_000_000), "01:00");
    assert_eq!(format_mpris_time_us(3_599_999_999), "59:59");
    assert_eq!(format_mpris_time_us(3_600_000_000), "1:00:00");
    assert_eq!(format_mpris_time_us(i64::MAX), "2562047788:00:54");

    assert_eq!(format_mpris_elapsed_total(-5_000_000, Some(90_000_000)), "00:00 / 01:30");
    assert_eq!(format_mpris_elapsed_total(120_000_000, Some(90_000_000)), "01:30 / 01:30");
    assert_eq!(format_mpris_elapsed_total(15_000_000, None), "00:15 / 00:00");
    assert_eq!(format_mpris_elapsed_total(15_000_000, Some(0)), "00:15 / 00:00");
    assert_eq!(format_mpris_elapsed_total(15_000_000, Some(-10)), "00:15 / 00:00");
}

#[test]
fn validate_local_art_path_rejects_malformed_urls_traversal_and_accepts_valid() {
    let dir = TempDirGuard::new("art-url");
    let spaced = dir.0.join("cover art.PNG");
    let txt = dir.0.join("notes.txt");
    let subdir_png = dir.0.join("folder.png");
    std::fs::write(&spaced, b"stub").expect("write png");
    std::fs::write(&txt, b"stub").expect("write txt");
    std::fs::create_dir(&subdir_png).expect("mkdir .png");

    // Accepted forms: percent-encoded space + uppercase ext, localhost host, surrounding whitespace
    let encoded = format!("file://{}/cover%20art.PNG", dir.0.display());
    assert_eq!(validate_local_art_path(&encoded), Some(spaced.clone()));
    let localhost = format!("  file://localhost{}/cover%20art.PNG  ", dir.0.display());
    assert_eq!(validate_local_art_path(&localhost), Some(spaced));

    // Rejected schemes, hosts, extensions, traversal, NUL, malformed percent-encoding, directory
    for bad in [
        "".to_string(),
        "http://example.com/a.png".to_string(),
        "https://example.com/a.png".to_string(),
        "data:image/png;base64,AA==".to_string(),
        "ftp://localhost/a.png".to_string(),
        format!("file://evil.example{}/cover%20art.PNG", dir.0.display()),
        format!("file://{}", txt.display()),
        format!("file://{}", subdir_png.display()),
        format!("file://{}/../escape.png", dir.0.display()),
        format!("file://{}/%2e%2e/escape.png", dir.0.display()),
        format!("file://{}/a%00.png", dir.0.display()),
        format!("file://{}/bad%2", dir.0.display()),
        format!("file://{}/bad%ZZ.png", dir.0.display()),
        format!("file://{}/bad%FF.png", dir.0.display()),
    ] {
        assert_eq!(validate_local_art_path(&bad), None, "must reject {bad:?}");
    }
}
