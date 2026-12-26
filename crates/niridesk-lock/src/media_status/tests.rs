//! Unit tests for `niridesk-lock` `media_status` battery aggregation, MPRIS Bidi sanitization,
//! privacy toggles, hit boxes, and immediate full-queue worker shutdown.

use std::fs;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::{MediaCommand, UiLocale};
use niridesk_sys::{MprisPlaybackStatus, MprisTrackInfo};

use super::*;

fn unique_temp_dir(prefix: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("{prefix}-{}-{nanos}", std::process::id()))
}

fn sample_track(bus: &str, identity: &str, title: &str, artist: &str) -> MprisTrackInfo {
    MprisTrackInfo {
        bus_name: bus.to_string(),
        player_identity: identity.to_string(),
        title: title.to_string(),
        artist: artist.to_string(),
        album: String::new(),
        art_url: None,
        status: MprisPlaybackStatus::Playing,
        position_us: 0,
        length_us: Some(180_000_000),
    }
}

#[test]
fn battery_probe_returns_none_on_desktop_or_missing_sysfs_dir() {
    let tmp = unique_temp_dir("niridesk-lock-bat-desktop");
    fs::create_dir_all(&tmp).unwrap();
    // Desktop AC adapter only (no Battery type).
    let ac = tmp.join("AC");
    fs::create_dir_all(&ac).unwrap();
    fs::write(ac.join("type"), "Mains\n").unwrap();
    fs::write(ac.join("online"), "1\n").unwrap();
    assert_eq!(probe_system_battery_in(&tmp), None);

    // Peripheral wireless mouse battery (`scope = Device`) must NOT show up as laptop battery.
    let mouse = tmp.join("hidpp_battery_0");
    fs::create_dir_all(&mouse).unwrap();
    fs::write(mouse.join("type"), "Battery\n").unwrap();
    fs::write(mouse.join("scope"), "Device\n").unwrap();
    fs::write(mouse.join("capacity"), "72\n").unwrap();
    fs::write(mouse.join("status"), "Discharging\n").unwrap();
    assert_eq!(probe_system_battery_in(&tmp), None);

    let _ = fs::remove_dir_all(&tmp);
    assert_eq!(
        probe_system_battery_in(Path::new("/nonexistent/niridesk-power-supply")),
        None
    );
}

#[test]
fn battery_probe_handles_single_and_non_bat0_names_and_corrupt_files() {
    let tmp = unique_temp_dir("niridesk-lock-bat-single");
    let bat = tmp.join("BAT1"); // Non-BAT0 name!
    fs::create_dir_all(&bat).unwrap();
    fs::write(bat.join("type"), "Battery\n").unwrap();
    fs::write(bat.join("capacity"), "125\n").unwrap(); // clamped to 100
    fs::write(bat.join("status"), "Charging\n").unwrap();

    let bad = tmp.join("BAT_BAD");
    fs::create_dir_all(&bad).unwrap();
    fs::write(bad.join("type"), "Battery\n").unwrap();
    fs::write(bad.join("capacity"), "corrupt-data\n").unwrap();
    fs::write(bad.join("energy_now"), "abc\n").unwrap();
    fs::write(bad.join("energy_full"), "0\n").unwrap();

    let snap = probe_system_battery_in(&tmp).expect("BAT1 must be detected");
    assert_eq!(snap.percent, 100);
    assert_eq!(snap.state, BatteryChargeState::Charging);
    assert_eq!(snap.battery_count, 1);
    assert_eq!(snap.percent_label(), "100%");
    assert!(!snap.state.is_low_warning(15));

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn battery_probe_weights_multi_battery_energy_and_respects_present_zero() {
    let tmp = unique_temp_dir("niridesk-lock-bat-multi");
    let b0 = tmp.join("BAT0");
    let b1 = tmp.join("BAT1");
    let b2 = tmp.join("BAT2");
    fs::create_dir_all(&b0).unwrap();
    fs::create_dir_all(&b1).unwrap();
    fs::create_dir_all(&b2).unwrap();

    // 24Wh capacity, 12Wh remaining (50%) — Full
    fs::write(b0.join("type"), "Battery\n").unwrap();
    fs::write(b0.join("energy_now"), "12000000\n").unwrap();
    fs::write(b0.join("energy_full"), "24000000\n").unwrap();
    fs::write(b0.join("status"), "Full\n").unwrap();

    // 72Wh capacity, 72Wh remaining (100%) — Discharging
    fs::write(b1.join("type"), "Battery\n").unwrap();
    fs::write(b1.join("energy_now"), "72000000\n").unwrap();
    fs::write(b1.join("energy_full"), "72000000\n").unwrap();
    fs::write(b1.join("status"), "Discharging\n").unwrap();

    // Empty bay (`present = 0`) — must be ignored
    fs::write(b2.join("type"), "Battery\n").unwrap();
    fs::write(b2.join("present"), "0\n").unwrap();
    fs::write(b2.join("capacity"), "0\n").unwrap();

    // Weighted total: (12 + 72) / (24 + 72) = 84 / 96 = 87.5% -> rounds to 88%
    let snap = probe_system_battery_in(&tmp).expect("multi-battery snapshot");
    assert_eq!(snap.percent, 88);
    assert_eq!(snap.state, BatteryChargeState::Discharging);
    assert_eq!(snap.battery_count, 2);
    assert!(snap.state.is_low_warning(18));
    assert!(!snap.state.is_low_warning(25));

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn battery_labels_pass_single_language_validation() {
    let snap = BatterySnapshot {
        percent: 64,
        state: BatteryChargeState::Charging,
        battery_count: 1,
    };
    for locale in UiLocale::ALL {
        assert_eq!(
            validate_single_language_copy(locale, &snap.percent_label()),
            Ok(())
        );
        for state in [
            BatteryChargeState::Charging,
            BatteryChargeState::Discharging,
            BatteryChargeState::Full,
            BatteryChargeState::NotCharging,
            BatteryChargeState::Unknown,
        ] {
            let s = BatterySnapshot {
                percent: 50,
                state,
                battery_count: 1,
            };
            assert_eq!(
                validate_single_language_copy(locale, s.status_label(locale)),
                Ok(())
            );
        }
    }
}

#[test]
fn mpris_snapshot_excludes_wallpaper_daemons_and_stopped_empty_tracks() {
    let wp1 = sample_track(
        "org.mpris.MediaPlayer2.mpvpaper",
        "mpvpaper",
        "Wallpaper Video",
        "Loop",
    );
    assert_eq!(NowPlayingSnapshot::from_mpris_track(&wp1), None);

    let wp2 = sample_track(
        "org.mpris.MediaPlayer2.instance123",
        "niridesk-wallpaperd",
        "Scene",
        "WE",
    );
    assert_eq!(NowPlayingSnapshot::from_mpris_track(&wp2), None);

    let mut stopped = sample_track("org.mpris.MediaPlayer2.spotify", "Spotify", "  ", "Artist");
    stopped.status = MprisPlaybackStatus::Stopped;
    assert_eq!(NowPlayingSnapshot::from_mpris_track(&stopped), None);

    let valid = sample_track(
        "org.mpris.MediaPlayer2.spotify",
        "Spotify",
        "World is Mine\n\tLive",
        "Hatsune Miku",
    );
    let snap = NowPlayingSnapshot::from_mpris_track(&valid).expect("real player allowed");
    assert_eq!(snap.title, "World is Mine Live");
    assert_eq!(snap.artist, "Hatsune Miku");
    assert!(snap.playing);
}

#[test]
fn mpris_truncation_handles_multibyte_utf8_and_control_chars_safely() {
    let long_cjk = "初音未来十周年纪念交响乐现场版高清修复版超级长标题测试字符串超过三十四个字符";
    let truncated = sanitize_and_truncate(long_cjk, 12);
    assert_eq!(truncated.chars().count(), 12);
    assert!(truncated.ends_with('…'));

    assert_eq!(sanitize_and_truncate("a\n\tb   c", 20), "a b c");
    assert_eq!(sanitize_and_truncate("hello", 1), "…");
    assert_eq!(sanitize_and_truncate("hello", 0), "");

    let empty_meta = NowPlayingSnapshot {
        bus_name: "org.mpris.MediaPlayer2.mpv".into(),
        player_identity: String::new(),
        title: String::new(),
        artist: String::new(),
        playing: false,
    };
    for locale in UiLocale::ALL {
        assert_eq!(
            validate_single_language_copy(locale, &empty_meta.display_title(locale)),
            Ok(())
        );
        assert_eq!(
            validate_single_language_copy(locale, &empty_meta.display_subtitle(locale)),
            Ok(())
        );
        assert_eq!(
            validate_single_language_copy(locale, empty_meta.playback_state_label(locale)),
            Ok(())
        );
    }
}

#[test]
fn sanitize_and_truncate_strips_unicode_bidi_overrides_and_isolates() {
    const CANONICAL_17_BIDI: [char; 17] = [
        '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
        '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
        '\u{2068}', '\u{2069}', '\u{FEFF}',
    ];

    let poisoned = concat!(
        "Track\u{202E}gpj.exe",
        "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}",
        "\u{202A}\u{202B}\u{202C}\u{202D}",
        "\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}",
        " 中文"
    );
    let clean = sanitize_and_truncate(poisoned, 64);
    assert_eq!(clean, "Trackgpj.exe 中文");
    assert!(!clean.chars().any(|c| CANONICAL_17_BIDI.contains(&c)));

    for ch in CANONICAL_17_BIDI {
        let wrapped = format!("A{ch}B");
        assert_eq!(
            sanitize_and_truncate(&wrapped, 16),
            "AB",
            "expected U+{:04X} to be stripped",
            ch as u32
        );
    }

    // `NowPlayingSnapshot::from_mpris_track` must strip all 17 code points across metadata fields.
    let track = sample_track(
        "org.mpris.MediaPlayer2.spotify",
        "\u{061C}Spot\u{200B}ify\u{FEFF}",
        poisoned,
        "\u{2060}Artist\u{200D} Name\u{200C}",
    );
    let snap = NowPlayingSnapshot::from_mpris_track(&track).expect("valid track");
    assert_eq!(snap.player_identity, "Spotify");
    assert_eq!(snap.title, "Trackgpj.exe 中文");
    assert_eq!(snap.artist, "Artist Name");
}

#[test]
fn privacy_hide_media_toggle_honors_env_override_over_config() {
    assert!(!resolve_hide_media_setting(None, None));
    assert!(resolve_hide_media_setting(Some(true), None));
    assert!(!resolve_hide_media_setting(Some(false), None));
    assert!(resolve_hide_media_setting(Some(false), Some("1")));
    assert!(resolve_hide_media_setting(Some(false), Some("TRUE")));
    assert!(!resolve_hide_media_setting(Some(true), Some("0")));
    assert!(!resolve_hide_media_setting(Some(true), Some("false")));
    // Invalid env value falls back cleanly to config preference.
    assert!(resolve_hide_media_setting(Some(true), Some("maybe")));
}

#[test]
fn media_hit_targets_dispatch_exact_button_actions() {
    let targets = MediaHitTargets {
        card: HitRect::new(100.0, 200.0, 400.0, 64.0),
        previous: HitRect::new(370.0, 218.0, 28.0, 28.0),
        play_pause: HitRect::new(406.0, 218.0, 28.0, 28.0),
        next: HitRect::new(442.0, 218.0, 28.0, 28.0),
    };
    assert_eq!(
        targets.hit_test(380.0, 230.0),
        Some(MediaControlAction::Previous)
    );
    assert_eq!(
        targets.hit_test(420.0, 230.0),
        Some(MediaControlAction::PlayPause)
    );
    assert_eq!(
        targets.hit_test(456.0, 230.0),
        Some(MediaControlAction::Next)
    );
    assert_eq!(targets.hit_test(120.0, 230.0), None);
    assert_eq!(targets.hit_test(402.0, 230.0), None); // gap between buttons
    assert_eq!(
        MediaControlAction::Previous.to_media_command(),
        MediaCommand::Previous
    );
    assert_eq!(
        MediaControlAction::PlayPause.to_media_command(),
        MediaCommand::PlayPause
    );
    assert_eq!(
        MediaControlAction::Next.to_media_command(),
        MediaCommand::Next
    );
}

#[test]
fn lock_status_worker_drop_halts_immediately_even_when_command_queue_is_full() {
    let (tx, _rx) = UnixStream::pair().expect("unix stream pair");
    let wakeup_fd = Arc::new(OwnedFd::from(tx));
    let worker = LockStatusWorker::spawn(true, wakeup_fd).expect("spawn worker");
    for _ in 0..12 {
        worker.send_media_command(MediaCommand::PlayPause, None);
    }
    let _ = worker.snapshot();
    drop(worker);
}
