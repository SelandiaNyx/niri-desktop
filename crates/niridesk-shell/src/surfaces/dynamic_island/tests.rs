//! Unit & offscreen GTK4 tests for [`DynamicIslandSurface`]: state-adaptive flanking transport
//! controls (`Playing -> ±15s seek`, `Paused/Stopped -> Previous/Next`), scrubber readout, hover +
//! click promotion logic, MPRIS text/Bidi/control/whitespace sanitization, local album art path
//! validation, time formatting overflow boundaries, and strict single-language copy purity.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use gtk4::prelude::*;
use niridesk_design::validate_single_language_copy;
use niridesk_ipc::{MediaCommand, UiLocale};
use niridesk_sys::{MprisPlaybackStatus, MprisTrackInfo, StateStore, UserDesktopState};
use tokio::sync::mpsc;

use super::*;
use crate::state::{ShellModel, UiEvent};
use crate::surfaces::collect_widget_copy_strings;
use crate::surfaces::mpris_shared::{
    MAX_MPRIS_ALBUM_CHARS, MAX_MPRIS_ARTIST_CHARS, MAX_MPRIS_PLAYER_CHARS, MAX_MPRIS_TITLE_CHARS,
    format_mpris_elapsed_total, format_mpris_time_us, sanitize_mpris_labels, sanitize_mpris_text,
    validate_local_art_path,
};

/// Canonical 17 Unicode Bidi override/isolate/mark and invisible format scalars.
const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// Representative 18 Unicode whitespace scalars spanning ASCII, C1, Latin-1,
/// Ogham, General Punctuation, Line/Paragraph separators, and Ideographic space.
const UNICODE_WS_18: [char; 18] = [
    '\t', '\n', '\u{000B}', '\u{000C}', '\r', ' ', '\u{0085}', '\u{00A0}', '\u{1680}', '\u{2000}',
    '\u{2002}', '\u{2003}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
];

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// RAII temporary directory scoped by PID + monotonic `AtomicU64` sequence.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "niridesk-island-test-{label}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp test dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn c0_c1_controls() -> Vec<char> {
    ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
        .collect()
}

fn sample_track(
    status: MprisPlaybackStatus,
    pos_secs: i64,
    len_secs: Option<i64>,
) -> MprisTrackInfo {
    MprisTrackInfo {
        bus_name: "org.mpris.MediaPlayer2.spotify".to_string(),
        player_identity: "Spotify".to_string(),
        title: "Nightcall".to_string(),
        artist: "Kavinsky".to_string(),
        album: "OutRun".to_string(),
        art_url: None,
        status,
        position_us: pos_secs * 1_000_000,
        length_us: len_secs.map(|s| s * 1_000_000),
    }
}

#[test]
fn side_actions_swap_cleanly_between_seek_when_playing_and_track_step_when_not_playing() {
    assert_eq!(
        resolve_island_side_actions(true),
        (
            IslandSideAction::SeekRelativeUs(-ISLAND_SEEK_STEP_US),
            IslandSideAction::SeekRelativeUs(ISLAND_SEEK_STEP_US),
        )
    );
    assert_eq!(
        resolve_island_side_actions(false),
        (
            IslandSideAction::TrackStep(MediaCommand::Previous),
            IslandSideAction::TrackStep(MediaCommand::Next),
        )
    );
}

#[test]
fn rail_pill_click_promotes_fresh_hover_instead_of_immediately_closing() {
    assert_eq!(
        resolve_rail_pill_click(false, None, 0),
        IslandPillClickOutcome::OpenPinned
    );
    assert_eq!(
        resolve_rail_pill_click(false, Some(IslandOpenTrigger::Hover), u64::MAX),
        IslandPillClickOutcome::OpenPinned
    );
    assert_eq!(
        resolve_rail_pill_click(false, Some(IslandOpenTrigger::PinnedClick), 0),
        IslandPillClickOutcome::OpenPinned
    );
    assert_eq!(
        resolve_rail_pill_click(true, Some(IslandOpenTrigger::Hover), 0),
        IslandPillClickOutcome::PromoteHoverToPinned
    );
    assert_eq!(
        resolve_rail_pill_click(
            true,
            Some(IslandOpenTrigger::Hover),
            HOVER_CLICK_PROMOTE_WINDOW_MS.saturating_sub(1),
        ),
        IslandPillClickOutcome::PromoteHoverToPinned
    );
    assert_eq!(
        resolve_rail_pill_click(
            true,
            Some(IslandOpenTrigger::Hover),
            HOVER_CLICK_PROMOTE_WINDOW_MS,
        ),
        IslandPillClickOutcome::Close
    );
    assert_eq!(
        resolve_rail_pill_click(true, Some(IslandOpenTrigger::Hover), u64::MAX),
        IslandPillClickOutcome::Close
    );
    assert_eq!(
        resolve_rail_pill_click(true, Some(IslandOpenTrigger::PinnedClick), 0),
        IslandPillClickOutcome::Close
    );
    assert_eq!(
        resolve_rail_pill_click(true, None, 0),
        IslandPillClickOutcome::Close
    );
}

#[test]
fn mpris_text_and_label_sanitizers_neutralize_bidi_controls_and_unicode_ws() {
    let controls = c0_c1_controls();
    assert_eq!(ALL_17_BIDI.len(), 17);
    assert_eq!(controls.len(), 65);
    assert_eq!(UNICODE_WS_18.len(), 18);

    for ch in ALL_17_BIDI {
        assert_eq!(sanitize_mpris_text(&format!("a{ch}b"), 16), "ab");
        assert_eq!(sanitize_mpris_text(&ch.to_string(), 16), "");
    }
    for ch in controls {
        let expected = if matches!(ch, '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}') {
            "a b"
        } else {
            "ab"
        };
        assert_eq!(sanitize_mpris_text(&format!("a{ch}b"), 16), expected);
    }
    for ws in UNICODE_WS_18 {
        assert_eq!(sanitize_mpris_text(&format!("{ws}a{ws}b{ws}"), 16), "a b");
    }

    // Bounds enforcement on every MPRIS display field.
    let long = "音".repeat(MAX_MPRIS_TITLE_CHARS + 20);
    let track = MprisTrackInfo {
        bus_name: "org.mpris.MediaPlayer2.test".to_string(),
        player_identity: "p".repeat(MAX_MPRIS_PLAYER_CHARS + 10),
        title: long.clone(),
        artist: "a".repeat(MAX_MPRIS_ARTIST_CHARS + 10),
        album: "b".repeat(MAX_MPRIS_ALBUM_CHARS + 10),
        art_url: None,
        status: MprisPlaybackStatus::Playing,
        position_us: 0,
        length_us: Some(1_000_000),
    };
    let clean = sanitize_mpris_labels(&track, UiLocale::EnUs);
    assert_eq!(clean.player_identity.chars().count(), MAX_MPRIS_PLAYER_CHARS);
    assert_eq!(clean.title.chars().count(), MAX_MPRIS_TITLE_CHARS);
    assert_eq!(clean.artist.chars().count(), MAX_MPRIS_ARTIST_CHARS);
    assert!(clean.player_is_user_content && clean.title_is_user_content);
    assert!(clean.artist_is_user_content && clean.subtitle_is_user_content);
}

#[test]
fn mpris_label_fallbacks_stay_single_language_pure_across_all_empty_combinations() {
    let hostile_blank = "\u{202E}\u{200B}\x00\x1b\r\n\t\u{0085}\u{3000}\u{FEFF}";
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        for has_player in [false, true] {
            for has_title in [false, true] {
                for has_artist in [false, true] {
                    for has_album in [false, true] {
                        let track = MprisTrackInfo {
                            bus_name: "org.mpris.MediaPlayer2.test".to_string(),
                            player_identity: if has_player { "Player" } else { hostile_blank }
                                .to_string(),
                            title: if has_title { "Track" } else { hostile_blank }.to_string(),
                            artist: if has_artist { "Artist" } else { hostile_blank }.to_string(),
                            album: if has_album { "Album" } else { hostile_blank }.to_string(),
                            art_url: None,
                            status: MprisPlaybackStatus::Paused,
                            position_us: 0,
                            length_us: None,
                        };
                        let clean = sanitize_mpris_labels(&track, loc);
                        if !clean.player_is_user_content {
                            validate_single_language_copy(loc, &clean.player_label).unwrap();
                        }
                        if !clean.title_is_user_content {
                            validate_single_language_copy(loc, &clean.title).unwrap();
                        }
                        if !clean.artist_is_user_content {
                            validate_single_language_copy(loc, &clean.artist).unwrap();
                        }
                        if !clean.subtitle_is_user_content {
                            validate_single_language_copy(loc, &clean.subtitle).unwrap();
                        }
                        match (has_artist, has_album) {
                            (true, true) => assert_eq!(clean.subtitle, "Artist · Album"),
                            (true, false) => assert_eq!(clean.subtitle, "Artist"),
                            (false, true) => assert_eq!(clean.subtitle, "Album"),
                            (false, false) => {
                                assert_eq!(clean.subtitle_is_user_content, has_player);
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn mpris_time_formatting_handles_negative_hour_rollover_and_i64_extremes() {
    assert_eq!(format_mpris_time_us(i64::MIN), "00:00");
    assert_eq!(format_mpris_time_us(-1), "00:00");
    assert_eq!(format_mpris_time_us(0), "00:00");
    assert_eq!(format_mpris_time_us(999_999), "00:00");
    assert_eq!(format_mpris_time_us(1_000_000), "00:01");
    assert_eq!(format_mpris_time_us(3_599_999_999), "59:59");
    assert_eq!(format_mpris_time_us(3_600_000_000), "1:00:00");
    assert_eq!(format_mpris_time_us(3_661_000_000), "1:01:01");
    assert_eq!(format_mpris_time_us(i64::MAX), "2562047788:00:54");

    assert_eq!(format_mpris_elapsed_total(-10, None), "00:00 / 00:00");
    assert_eq!(format_mpris_elapsed_total(5_000_000, Some(0)), "00:05 / 00:00");
    assert_eq!(format_mpris_elapsed_total(5_000_000, Some(-1)), "00:05 / 00:00");
    assert_eq!(
        format_mpris_elapsed_total(999_000_000, Some(120_000_000)),
        "02:00 / 02:00"
    );
    assert_eq!(
        format_mpris_elapsed_total(i64::MAX, Some(i64::MAX)),
        "2562047788:00:54 / 2562047788:00:54"
    );
}

#[test]
fn validate_local_art_path_enforces_extension_symlink_size_and_url_safety() {
    let tmp = TempDir::new("art");
    for ext in ["png", "JPG", "jpeg", "webp", "gif", "bmp", "avif"] {
        let p = tmp.path().join(format!("cover.{ext}"));
        fs::write(&p, b"img").expect("write stub image");
        let url = format!("file://{}", p.display());
        assert_eq!(validate_local_art_path(&url), Some(p.clone()));
        let localhost_url = format!("file://localhost{}", p.display());
        assert_eq!(validate_local_art_path(&localhost_url), Some(p));
    }

    // Percent-encoded UTF-8 filename with spaces and CJK characters.
    let spaced = tmp.path().join("my cover.png");
    fs::write(&spaced, b"img").expect("write spaced image");
    assert_eq!(
        validate_local_art_path(&format!("file://{}/my%20cover.png", tmp.path().display())),
        Some(spaced)
    );

    // Oversized sparse file (> 8 MiB) must be rejected without allocating 8 MiB on disk.
    let huge = tmp.path().join("huge.png");
    let huge_file = fs::File::create(&huge).expect("create sparse file");
    huge_file
        .set_len(8 * 1024 * 1024 + 1)
        .expect("set sparse length");
    assert_eq!(
        validate_local_art_path(&format!("file://{}", huge.display())),
        None
    );

    // Directory, non-image extension, traversal, remote hosts/schemes, malformed %XX, NUL, Bidi.
    let dir_png = tmp.path().join("folder.png");
    fs::create_dir(&dir_png).expect("create dir");
    let txt = tmp.path().join("note.txt");
    fs::write(&txt, b"text").expect("write txt");

    for bad in [
        format!("file://{}", dir_png.display()),
        format!("file://{}", txt.display()),
        format!("file://{}/../cover.png", tmp.path().display()),
        format!("file://evilhost{}/cover.png", tmp.path().display()),
        format!("file://{}/cover%00.png", tmp.path().display()),
        format!("file://{}/cover%2.png", tmp.path().display()),
        format!("file://{}/cover%ZZ.png", tmp.path().display()),
        format!("\u{202E}file://{}/cover.png", tmp.path().display()),
        "http://example.com/cover.png".to_string(),
        "https://example.com/cover.png".to_string(),
        "data:image/png;base64,AAAA".to_string(),
        "ftp://example.com/cover.png".to_string(),
        "".to_string(),
    ] {
        assert_eq!(
            validate_local_art_path(&bad),
            None,
            "expected rejection for {bad:?}"
        );
    }

    #[cfg(unix)]
    {
        let target = tmp.path().join("real.png");
        let link = tmp.path().join("sym.png");
        fs::write(&target, b"img").expect("write real target");
        std::os::unix::fs::symlink(&target, &link).expect("create symlink");
        assert_eq!(
            validate_local_art_path(&format!("file://{}", link.display())),
            None
        );
    }
}

#[test]
fn dynamic_island_adaptive_buttons_progress_and_copy_purity() {
    crate::run_on_gtk_test_thread(|| {
        if !crate::init_gtk_test_display() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.DynamicIslandUnit")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();

        let store = StateStore::open_in_memory().unwrap();
        let mut model = ShellModel::new(true, store, UserDesktopState::default());
        model.snapshot.locale = UiLocale::ZhCn;

        let (ui_tx, mut ui_rx) = mpsc::unbounded_channel();
        let island = DynamicIslandSurface::new(&app, &model, ui_tx);

        // 1. Playing state: left = Rewind -15s, center = Pause, right = Forward +15s + scrubber visible
        model.mpris = Some(sample_track(MprisPlaybackStatus::Playing, 84, Some(225)));
        island.sync_from_model(&model);
        assert!(island.scrubber_box.property::<bool>("visible"));
        assert_eq!(island.elapsed_label.text().as_str(), "01:24");
        assert_eq!(island.total_label.text().as_str(), "03:45");
        assert!(island.left_seek_label.property::<bool>("visible"));
        assert!(island.right_seek_label.property::<bool>("visible"));
        assert_eq!(
            island.left_icon.icon_name().as_deref(),
            Some("media-seek-backward-symbolic")
        );
        assert_eq!(
            island.play_icon.icon_name().as_deref(),
            Some("media-playback-pause-symbolic")
        );
        assert_eq!(
            island.right_icon.icon_name().as_deref(),
            Some("media-seek-forward-symbolic")
        );

        // Clicking right (+15s) emits MprisSeekRelative(+15s) and optimistically updates elapsed to 01:39
        island.right_btn.emit_clicked();
        match ui_rx.try_recv().expect("seek forward event") {
            UiEvent::MprisSeekRelative {
                bus_name,
                offset_us,
            } => {
                assert_eq!(bus_name.as_deref(), Some("org.mpris.MediaPlayer2.spotify"));
                assert_eq!(offset_us, 15_000_000);
            }
            _ => panic!("expected MprisSeekRelative"),
        }
        assert_eq!(island.elapsed_label.text().as_str(), "01:39");

        // Clicking left (-15s) emits MprisSeekRelative(-15s) and updates back to 01:24
        island.left_btn.emit_clicked();
        match ui_rx.try_recv().expect("seek backward event") {
            UiEvent::MprisSeekRelative { offset_us, .. } => assert_eq!(offset_us, -15_000_000),
            _ => panic!("expected MprisSeekRelative"),
        }
        assert_eq!(island.elapsed_label.text().as_str(), "01:24");

        // 2. Paused / Stopped (finished playback): left = Previous, center = Play, right = Next!
        for finished_status in [MprisPlaybackStatus::Paused, MprisPlaybackStatus::Stopped] {
            model.mpris = Some(sample_track(finished_status, 225, Some(225)));
            island.sync_from_model(&model);
            assert!(!island.left_seek_label.property::<bool>("visible"));
            assert!(!island.right_seek_label.property::<bool>("visible"));
            assert_eq!(
                island.left_icon.icon_name().as_deref(),
                Some("media-skip-backward-symbolic")
            );
            assert_eq!(
                island.play_icon.icon_name().as_deref(),
                Some("media-playback-start-symbolic")
            );
            assert_eq!(
                island.right_icon.icon_name().as_deref(),
                Some("media-skip-forward-symbolic")
            );
            assert!(island.left_btn.is_sensitive());
            assert!(island.right_btn.is_sensitive());

            island.left_btn.emit_clicked();
            match ui_rx.try_recv().expect("previous event") {
                UiEvent::MprisPlayerControl { command, .. } => {
                    assert_eq!(command, MediaCommand::Previous);
                }
                _ => panic!("expected MprisPlayerControl(Previous)"),
            }
            island.right_btn.emit_clicked();
            match ui_rx.try_recv().expect("next event") {
                UiEvent::MprisPlayerControl { command, .. } => {
                    assert_eq!(command, MediaCommand::Next);
                }
                _ => panic!("expected MprisPlayerControl(Next)"),
            }
            island.play_btn.emit_clicked();
            match ui_rx.try_recv().expect("playpause event") {
                UiEvent::MprisPlayerControl { command, .. } => {
                    assert_eq!(command, MediaCommand::PlayPause);
                }
                _ => panic!("expected MprisPlayerControl(PlayPause)"),
            }
        }

        // 3. Strict single-language copy purity audit in both ZhCn and EnUs (active & idle)
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            model.snapshot.locale = loc;
            for track_opt in [
                None,
                Some(sample_track(MprisPlaybackStatus::Playing, 30, Some(180))),
                Some(sample_track(MprisPlaybackStatus::Stopped, 180, Some(180))),
            ] {
                model.mpris = track_opt;
                island.sync_from_model(&model);
                for (ctx, txt) in collect_widget_copy_strings(&island.window) {
                    if let Err(err) = validate_single_language_copy(loc, &txt) {
                        panic!("DynamicIsland locale {loc:?} violation at {ctx}: {txt:?} -> {err}");
                    }
                }
            }
        }

        island.window.set_visible(false);
    });
}
