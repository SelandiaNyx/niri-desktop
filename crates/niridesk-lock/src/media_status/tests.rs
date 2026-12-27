//! Unit tests for `niridesk-lock` `media_status` battery aggregation, MPRIS Bidi/control/whitespace
//! sanitization, privacy toggles, hit boxes, and immediate full-queue worker shutdown.

use std::fs;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::{MediaCommand, UiLocale};
use niridesk_sys::{MprisPlaybackStatus, MprisTrackInfo};

use super::*;

static TEMP_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

/// RAII temporary directory guard scoped with PID, monotonic sequence counter, and timestamp.
struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let seq = TEMP_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "{prefix}-{}-{seq}-{nanos}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn write_supply(root: &Path, name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = root.join(name);
    fs::create_dir_all(&dir).expect("create supply dir");
    for (k, v) in files {
        fs::write(dir.join(k), v).expect("write supply file");
    }
    dir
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
fn battery_probe_returns_none_on_desktop_empty_or_missing_sysfs_dir() {
    let tmp = TempDirGuard::new("niridesk-lock-bat-desktop");
    assert_eq!(probe_system_battery_in(tmp.path()), None);

    // Regular file inside root must be ignored cleanly.
    fs::write(tmp.path().join("stray_file"), "Battery\n").unwrap();
    // Desktop AC adapter / USB / UPS / missing `type` entries.
    write_supply(tmp.path(), "AC", &[("type", "Mains\n"), ("online", "1\n")]);
    write_supply(tmp.path(), "USB0", &[("type", "USB\n"), ("capacity", "50\n")]);
    write_supply(tmp.path(), "NO_TYPE", &[("capacity", "50\n")]);
    // Peripheral wireless mouse battery (`scope = Device`) must NOT show up as laptop battery.
    write_supply(
        tmp.path(),
        "hidpp_battery_0",
        &[
            ("type", "Battery\n"),
            ("scope", "device\n"),
            ("capacity", "72\n"),
            ("status", "Discharging\n"),
        ],
    );
    assert_eq!(probe_system_battery_in(tmp.path()), None);

    let missing = tmp.path().join("does-not-exist");
    assert_eq!(probe_system_battery_in(&missing), None);
}

#[test]
fn battery_probe_handles_single_non_bat0_charge_fallback_and_corrupt_files() {
    let tmp = TempDirGuard::new("niridesk-lock-bat-single");
    write_supply(
        tmp.path(),
        "BAT1",
        &[
            ("type", "battery\n"),
            ("scope", "System\n"),
            ("present", "1\n"),
            ("capacity", "125\n"),
            ("status", "  ChArGiNg \n"),
        ],
    );
    write_supply(
        tmp.path(),
        "BAT_BAD",
        &[
            ("type", "Battery\n"),
            ("capacity", "corrupt-data\n"),
            ("energy_now", "abc\n"),
            ("energy_full", "0\n"),
        ],
    );
    write_supply(
        tmp.path(),
        "BAT_OVERFLOW",
        &[
            ("type", "Battery\n"),
            ("capacity", "99999999999999999999999999\n"),
            ("energy_now", "500\n"),
        ],
    );
    write_supply(
        tmp.path(),
        "BAT_FLOAT",
        &[("type", "Battery\n"), ("capacity", "50.5\n")],
    );

    let snap = probe_system_battery_in(tmp.path()).expect("BAT1 must be detected");
    assert_eq!(snap.percent, 100);
    assert_eq!(snap.state, BatteryChargeState::Charging);
    assert_eq!(snap.battery_count, 1);
    assert_eq!(snap.percent_label(), "100%");
    assert!(snap.state.is_charging());
    assert!(!snap.state.is_low_warning(0));

    // `charge_now`/`charge_full` fallback when `energy_*` is absent, clamping `now > full`.
    let chg = TempDirGuard::new("niridesk-lock-bat-charge");
    write_supply(
        chg.path(),
        "macsmc-battery",
        &[
            ("type", "Battery\n"),
            ("charge_now", "5200000\n"),
            ("charge_full", "5000000\n"),
            ("status", "Not Charging\n"),
        ],
    );
    let snap = probe_system_battery_in(chg.path()).expect("charge_* fallback");
    assert_eq!(snap.percent, 100);
    assert_eq!(snap.state, BatteryChargeState::NotCharging);

    // Negative capacity clamps to 0%; `energy_full == 0` falls back to `capacity`.
    let neg = TempDirGuard::new("niridesk-lock-bat-neg");
    write_supply(
        neg.path(),
        "BAT0",
        &[
            ("type", "Battery\n"),
            ("capacity", "-15\n"),
            ("energy_now", "100\n"),
            ("energy_full", "0\n"),
            ("status", "not  charging\n"),
        ],
    );
    let snap = probe_system_battery_in(neg.path()).expect("negative capacity clamped");
    assert_eq!(snap.percent, 0);
    assert_eq!(snap.state, BatteryChargeState::Unknown);

    // Huge `u64::MAX` counters must not overflow (weighted math uses `u128`).
    let huge = TempDirGuard::new("niridesk-lock-bat-u64max");
    write_supply(
        huge.path(),
        "BAT0",
        &[
            ("type", "Battery\n"),
            ("energy_now", &format!("{}\n", u64::MAX / 2)),
            ("energy_full", &format!("{}\n", u64::MAX)),
            ("status", "Discharging\n"),
        ],
    );
    write_supply(
        huge.path(),
        "BAT1",
        &[
            ("type", "Battery\n"),
            ("energy_now", &format!("{}\n", u64::MAX)),
            ("energy_full", &format!("{}\n", u64::MAX)),
            ("status", "Full\n"),
        ],
    );
    let snap = probe_system_battery_in(huge.path()).expect("u64::MAX safe");
    assert_eq!(snap.percent, 75);
    assert_eq!(snap.state, BatteryChargeState::Discharging);
    assert_eq!(snap.battery_count, 2);
}

#[test]
fn battery_probe_weights_mixed_and_multi_batteries_and_respects_present_zero() {
    let tmp = TempDirGuard::new("niridesk-lock-bat-multi");
    // 24Wh capacity, 12Wh remaining (50%) — Full
    write_supply(
        tmp.path(),
        "BAT0",
        &[
            ("type", "Battery\n"),
            ("energy_now", "12000000\n"),
            ("energy_full", "24000000\n"),
            ("status", "Full\n"),
        ],
    );
    // 72Wh capacity, 72Wh remaining (100%) — Discharging
    write_supply(
        tmp.path(),
        "BAT1",
        &[
            ("type", "Battery\n"),
            ("energy_now", "72000000\n"),
            ("energy_full", "72000000\n"),
            ("status", "Discharging\n"),
        ],
    );
    // Empty bay (`present = 0` with whitespace) — must be ignored
    write_supply(
        tmp.path(),
        "BAT2",
        &[
            ("type", "Battery\n"),
            ("present", " 0 \n"),
            ("capacity", "0\n"),
        ],
    );

    // Weighted total: (12 + 72) / (24 + 72) = 84 / 96 = 87.5% -> rounds to 88%
    let snap = probe_system_battery_in(tmp.path()).expect("multi-battery snapshot");
    assert_eq!(snap.percent, 88);
    assert_eq!(snap.state, BatteryChargeState::Discharging);
    assert_eq!(snap.battery_count, 2);

    // Mixed energy + capacity-only batteries average percentages cleanly (50% & 100% -> 75%).
    let mixed = TempDirGuard::new("niridesk-lock-bat-mixed");
    write_supply(
        mixed.path(),
        "BAT0",
        &[
            ("type", "Battery\n"),
            ("energy_now", "1000\n"),
            ("energy_full", "2000\n"),
            ("status", "Not Charging\n"),
        ],
    );
    write_supply(
        mixed.path(),
        "BAT1",
        &[
            ("type", "Battery\n"),
            ("capacity", "100\n"),
            ("status", "Unknown\n"),
        ],
    );
    let snap = probe_system_battery_in(mixed.path()).expect("mixed snapshot");
    assert_eq!(snap.percent, 75);
    assert_eq!(snap.state, BatteryChargeState::NotCharging);
    assert_eq!(snap.battery_count, 2);

    // Capacity-only rounding half-up: (33 + 34) / 2 = 33.5 -> 34%.
    let cap_only = TempDirGuard::new("niridesk-lock-bat-cap");
    write_supply(cap_only.path(), "BAT0", &[("type", "Battery\n"), ("capacity", "33\n")]);
    write_supply(cap_only.path(), "BAT1", &[("type", "Battery\n"), ("capacity", "34\n")]);
    let snap = probe_system_battery_in(cap_only.path()).expect("cap-only snapshot");
    assert_eq!(snap.percent, 34);
    assert_eq!(snap.state, BatteryChargeState::Unknown);

    // Never cross-pair `energy_now` (µWh) with `charge_full` (µAh) or vice versa.
    let cross_unit = TempDirGuard::new("niridesk-lock-bat-cross-unit");
    write_supply(
        cross_unit.path(),
        "BAT0",
        &[
            ("type", "Battery\n"),
            ("energy_now", "1000\n"),
            ("charge_full", "2000\n"),
        ],
    );
    write_supply(
        cross_unit.path(),
        "BAT1",
        &[
            ("type", "Battery\n"),
            ("charge_now", "1000\n"),
            ("energy_full", "2000\n"),
        ],
    );
    assert_eq!(probe_system_battery_in(cross_unit.path()), None);
}

#[test]
fn battery_state_thresholds_percent_clamp_and_single_language_labels() {
    for (state, expects_warn_at_low, expects_charging) in [
        (BatteryChargeState::Charging, false, true),
        (BatteryChargeState::Full, false, false),
        (BatteryChargeState::Discharging, true, false),
        (BatteryChargeState::NotCharging, true, false),
        (BatteryChargeState::Unknown, true, false),
    ] {
        assert_eq!(state.is_charging(), expects_charging);
        for pct in [0_u8, 19, 20] {
            assert_eq!(state.is_low_warning(pct), expects_warn_at_low);
        }
        for pct in [21_u8, 100, u8::MAX] {
            assert!(!state.is_low_warning(pct));
        }
    }

    assert_eq!(
        BatterySnapshot { percent: 0, state: BatteryChargeState::Unknown, battery_count: 1 }.percent_label(),
        "0%"
    );
    assert_eq!(
        BatterySnapshot { percent: 101, state: BatteryChargeState::Full, battery_count: 1 }.percent_label(),
        "100%"
    );
    assert_eq!(
        BatterySnapshot { percent: u8::MAX, state: BatteryChargeState::Full, battery_count: 1 }.percent_label(),
        "100%"
    );

    let snap = BatterySnapshot {
        percent: 64,
        state: BatteryChargeState::Charging,
        battery_count: 1,
    };
    for locale in UiLocale::ALL {
        assert_eq!(validate_single_language_copy(locale, &snap.percent_label()), Ok(()));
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
            assert_eq!(validate_single_language_copy(locale, s.status_label(locale)), Ok(()));
        }
    }
}

#[test]
fn mpris_snapshot_excludes_wallpaper_daemons_handles_status_and_fallbacks() {
    for (bus, id) in [
        ("org.mpris.MediaPlayer2.mpvpaper", "mpvpaper"),
        ("org.mpris.MediaPlayer2.instance123", "niridesk-wallpaperd"),
        ("org.mpris.MediaPlayer2.WallpaperD", "Player"),
        ("org.mpris.MediaPlayer2.custom", "Linux-WallpaperEngine"),
    ] {
        let wp = sample_track(bus, id, "Wallpaper Video", "Loop");
        assert_eq!(NowPlayingSnapshot::from_mpris_track(&wp), None);
    }

    let mut stopped_empty = sample_track("org.mpris.MediaPlayer2.spotify", "Spotify", "  \t\n", "Artist");
    stopped_empty.status = MprisPlaybackStatus::Stopped;
    assert_eq!(NowPlayingSnapshot::from_mpris_track(&stopped_empty), None);

    // Stopped tracks whose titles contain only invisible Bidi/control chars must be filtered out.
    let mut stopped_bidi_only = sample_track(
        "org.mpris.MediaPlayer2.spotify",
        "Spotify",
        "\u{200B}\u{202E}\u{0000}",
        "Artist",
    );
    stopped_bidi_only.status = MprisPlaybackStatus::Stopped;
    assert_eq!(NowPlayingSnapshot::from_mpris_track(&stopped_bidi_only), None);

    // Stopped with visible title stays visible with `playing == false`.
    let mut stopped_titled = sample_track("org.mpris.MediaPlayer2.vlc", "VLC", "Nocturne", "Chopin");
    stopped_titled.status = MprisPlaybackStatus::Stopped;
    let s = NowPlayingSnapshot::from_mpris_track(&stopped_titled).expect("titled stopped track");
    assert!(!s.playing);

    // Paused with empty title stays visible and truncates overly long fields to exact constants.
    let mut paused_long = sample_track(
        "org.mpris.MediaPlayer2.mpv",
        &"I".repeat(MAX_MEDIA_SUBTITLE_CHARS + 10),
        &"T".repeat(MAX_MEDIA_TITLE_CHARS + 10),
        &"A".repeat(MAX_MEDIA_SUBTITLE_CHARS + 10),
    );
    paused_long.status = MprisPlaybackStatus::Paused;
    let p = NowPlayingSnapshot::from_mpris_track(&paused_long).expect("paused track");
    assert!(!p.playing);
    assert_eq!(p.title.chars().count(), MAX_MEDIA_TITLE_CHARS);
    assert_eq!(p.artist.chars().count(), MAX_MEDIA_SUBTITLE_CHARS);
    assert_eq!(p.player_identity.chars().count(), MAX_MEDIA_SUBTITLE_CHARS);
    assert!(p.title.ends_with('…'));

    // Subtitle fallback order: artist -> player_identity -> playback state.
    let with_id_only = NowPlayingSnapshot {
        bus_name: "org.mpris.MediaPlayer2.mpv".into(),
        player_identity: "mpv".into(),
        title: "Track".into(),
        artist: String::new(),
        playing: true,
    };
    assert_eq!(with_id_only.display_subtitle(UiLocale::EnUs), "mpv");
    assert_eq!(with_id_only.display_title(UiLocale::EnUs), "Track");

    for playing in [false, true] {
        let empty_meta = NowPlayingSnapshot {
            bus_name: "org.mpris.MediaPlayer2.mpv".into(),
            player_identity: String::new(),
            title: String::new(),
            artist: String::new(),
            playing,
        };
        for locale in UiLocale::ALL {
            assert_eq!(validate_single_language_copy(locale, &empty_meta.display_title(locale)), Ok(()));
            assert_eq!(validate_single_language_copy(locale, &empty_meta.display_subtitle(locale)), Ok(()));
            assert_eq!(validate_single_language_copy(locale, empty_meta.playback_state_label(locale)), Ok(()));
        }
    }
}

#[test]
fn sanitize_and_truncate_strips_17_bidi_65_controls_and_collapses_18_unicode_ws() {
    const CANONICAL_17_BIDI: [char; 17] = [
        '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
        '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
        '\u{2068}', '\u{2069}', '\u{FEFF}',
    ];
    // 18 non-ASCII, non-control Unicode White_Space code points (U+0020 ASCII space handled too).
    const UNICODE_18_WS: [char; 18] = [
        '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
        '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}',
        '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
    ];

    let mut controls_65 = Vec::with_capacity(65);
    controls_65.extend((0x00_u32..=0x1F).filter_map(char::from_u32));
    controls_65.push('\u{007F}');
    controls_65.extend((0x80_u32..=0x9F).filter_map(char::from_u32));
    assert_eq!(controls_65.len(), 65);

    for ch in CANONICAL_17_BIDI {
        assert_eq!(
            sanitize_and_truncate(&format!("A{ch}B"), 16),
            "AB",
            "expected Bidi U+{:04X} stripped",
            ch as u32
        );
    }

    for ch in controls_65 {
        assert!(ch.is_control());
        assert_eq!(
            sanitize_and_truncate(&format!("{ch}A{ch}B{ch}"), 16),
            "A B",
            "expected control U+{:04X} replaced/collapsed",
            ch as u32
        );
    }

    for ch in UNICODE_18_WS {
        assert!(ch.is_whitespace() && !ch.is_control());
        assert_eq!(
            sanitize_and_truncate(&format!("{ch}A{ch}{ch}B{ch}"), 16),
            "A B",
            "expected Unicode WS U+{:04X} collapsed",
            ch as u32
        );
    }

    let poisoned = concat!(
        "Track\u{202E}gpj.exe",
        "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}",
        "\u{202A}\u{202B}\u{202C}\u{202D}",
        "\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}",
        "\u{3000}中文\u{0085}\u{009B}Live"
    );
    let track = sample_track(
        "org.mpris.MediaPlayer2.spotify",
        "\u{061C}Spot\u{200B}ify\u{FEFF}",
        poisoned,
        "\u{2060}Artist\u{200D}\u{2009}Name\u{200C}",
    );
    let snap = NowPlayingSnapshot::from_mpris_track(&track).expect("valid track");
    assert_eq!(snap.player_identity, "Spotify");
    assert_eq!(snap.title, "Trackgpj.exe 中文 Live");
    assert_eq!(snap.artist, "Artist Name");

    // Truncation boundaries including 4-byte emoji, CJK, exact fit, 0/1, and usize::MAX.
    let long_cjk = "初音未来十周年纪念交响乐现场版高清修复版超级长标题测试字符串超过三十四个字符";
    let truncated = sanitize_and_truncate(long_cjk, 12);
    assert_eq!(truncated.chars().count(), 12);
    assert!(truncated.ends_with('…'));
    assert_eq!(sanitize_and_truncate("🎵🎶🎧🎸🎹", 3), "🎵🎶…");
    assert_eq!(sanitize_and_truncate("hello", 5), "hello");
    assert_eq!(sanitize_and_truncate("hello", 4), "hel…");
    assert_eq!(sanitize_and_truncate("hello", 1), "…");
    assert_eq!(sanitize_and_truncate("x", 1), "x");
    assert_eq!(sanitize_and_truncate("", 1), "");
    assert_eq!(sanitize_and_truncate("hello", 0), "");
    assert_eq!(sanitize_and_truncate("hello", usize::MAX), "hello");
    assert_eq!(sanitize_and_truncate("\u{200B}\u{0000}\u{3000}\t\n", 16), "");
}

#[test]
fn privacy_hide_media_toggle_and_env_bool_parser_edge_cases() {
    for truthy in ["1", "true", "TRUE", " True ", "yes", "Yes", "on", "ON", "\u{00A0}true\u{3000}"] {
        assert_eq!(parse_env_bool(truthy), Some(true), "truthy: {truthy:?}");
        assert!(resolve_hide_media_setting(Some(false), Some(truthy)));
    }
    for falsy in ["0", "false", "FALSE", " False ", "no", "No", "off", "OFF"] {
        assert_eq!(parse_env_bool(falsy), Some(false), "falsy: {falsy:?}");
        assert!(!resolve_hide_media_setting(Some(true), Some(falsy)));
    }
    for invalid in ["", "   ", "maybe", "2", "-1", "y", "n", "t", "f", "true1", "true\0"] {
        assert_eq!(parse_env_bool(invalid), None, "invalid: {invalid:?}");
        assert!(resolve_hide_media_setting(Some(true), Some(invalid)));
        assert!(!resolve_hide_media_setting(Some(false), Some(invalid)));
        assert!(!resolve_hide_media_setting(None, Some(invalid)));
    }
    assert!(!resolve_hide_media_setting(None, None));
    assert!(resolve_hide_media_setting(Some(true), None));
}

#[test]
fn media_hit_targets_handle_boundaries_degenerate_non_finite_and_priority() {
    let rect = HitRect::new(10.0, 20.0, 30.0, 40.0);
    // Inclusive perimeter corners.
    assert!(rect.contains(10.0, 20.0));
    assert!(rect.contains(40.0, 20.0));
    assert!(rect.contains(10.0, 60.0));
    assert!(rect.contains(40.0, 60.0));
    // Just outside perimeter.
    assert!(!rect.contains(10.0 - 1e-9, 30.0));
    assert!(!rect.contains(40.0 + 1e-9, 30.0));
    assert!(!rect.contains(20.0, 20.0 - 1e-9));
    assert!(!rect.contains(20.0, 60.0 + 1e-9));
    // Non-finite query points.
    for &(px, py) in &[
        (f64::NAN, 30.0),
        (20.0, f64::NAN),
        (f64::INFINITY, 30.0),
        (f64::NEG_INFINITY, 30.0),
    ] {
        assert!(!rect.contains(px, py));
    }
    // Zero / negative / NaN rect dimensions never match.
    for bad in [
        HitRect::new(0.0, 0.0, 0.0, 10.0),
        HitRect::new(0.0, 0.0, 10.0, 0.0),
        HitRect::new(0.0, 0.0, -5.0, 10.0),
        HitRect::new(0.0, 0.0, 10.0, -5.0),
        HitRect::new(f64::NAN, 0.0, 10.0, 10.0),
        HitRect::new(0.0, 0.0, f64::NAN, 10.0),
    ] {
        assert!(!bad.contains(0.0, 0.0));
    }

    // Non-finite rect origin or extent never matches, even for infinite query points.
    for bad in [
        HitRect::new(0.0, 0.0, f64::INFINITY, 10.0),
        HitRect::new(0.0, 0.0, 10.0, f64::INFINITY),
        HitRect::new(f64::NEG_INFINITY, 0.0, 10.0, 10.0),
        HitRect::new(0.0, f64::INFINITY, 10.0, 10.0),
    ] {
        assert!(!bad.contains(f64::INFINITY, 5.0));
        assert!(!bad.contains(0.0, 5.0));
    }

    let targets = MediaHitTargets {
        card: HitRect::new(100.0, 200.0, 400.0, 64.0),
        previous: HitRect::new(370.0, 218.0, 28.0, 28.0),
        play_pause: HitRect::new(406.0, 218.0, 28.0, 28.0),
        next: HitRect::new(442.0, 218.0, 28.0, 28.0),
    };
    assert_eq!(targets.hit_test(380.0, 230.0), Some(MediaControlAction::Previous));
    assert_eq!(targets.hit_test(420.0, 230.0), Some(MediaControlAction::PlayPause));
    assert_eq!(targets.hit_test(456.0, 230.0), Some(MediaControlAction::Next));
    assert_eq!(targets.hit_test(120.0, 230.0), None);
    assert_eq!(targets.hit_test(402.0, 230.0), None); // gap between buttons

    // Overlapping buttons resolve deterministically in order: previous -> play_pause -> next.
    let overlap = HitRect::new(0.0, 0.0, 20.0, 20.0);
    let stacked = MediaHitTargets {
        card: overlap,
        previous: overlap,
        play_pause: overlap,
        next: overlap,
    };
    assert_eq!(stacked.hit_test(10.0, 10.0), Some(MediaControlAction::Previous));

    assert_eq!(MediaControlAction::Previous.to_media_command(), MediaCommand::Previous);
    assert_eq!(MediaControlAction::PlayPause.to_media_command(), MediaCommand::PlayPause);
    assert_eq!(MediaControlAction::Next.to_media_command(), MediaCommand::Next);
}

#[test]
fn lock_status_worker_drop_halts_immediately_even_when_command_queue_is_full() {
    assert_eq!(LockStatusSnapshot::default(), LockStatusSnapshot { battery: None, media: None });
    let (tx, _rx) = UnixStream::pair().expect("unix stream pair");
    let wakeup_fd = Arc::new(OwnedFd::from(tx));
    let worker = LockStatusWorker::spawn(true, wakeup_fd).expect("spawn worker");
    for i in 0..12 {
        let (cmd, bus) = match i % 3 {
            0 => (MediaCommand::Previous, None),
            1 => (MediaCommand::PlayPause, Some("org.mpris.MediaPlayer2.mpvpaper".to_string())),
            _ => (MediaCommand::Next, Some("org.mpris.MediaPlayer2.vlc".to_string())),
        };
        worker.send_media_command(cmd, bus);
    }
    let _ = worker.snapshot();
    drop(worker);
}
