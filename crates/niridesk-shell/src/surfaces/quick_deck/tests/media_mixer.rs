//! Quick Deck tests covering MPRIS time/art validation, LRU-4 album art caching,
//! per-app mixer signatures/copy, and mic-mute / MPRIS2 widget wiring.

use std::path::PathBuf;

use gtk4::prelude::*;
use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::{MprisPlaybackStatus, MprisTrackInfo, SinkInfo, StateStore, UserDesktopState};
use tokio::sync::mpsc;

use super::super::audio_brightness::{
    clamp_deck_brightness_pct, clamp_deck_volume_pct, format_sink_row_label,
};
use super::super::media_telemetry::{
    ALBUM_ART_CACHE_CAP, AlbumArtCache, format_mpris_elapsed_total, format_mpris_time_us,
    validate_local_art_path,
};
use super::super::per_app_mixer::{
    compute_mixer_structure_signature, format_mixer_toggle_label, format_stream_display_name,
};
use super::super::QuickDeckSurface;
use crate::state::{ShellModel, UiEvent};

#[test]
fn mpris_time_formatting_and_safe_local_art_validation() {
    assert_eq!(format_mpris_time_us(-1_000_000), "00:00");
    assert_eq!(format_mpris_time_us(0), "00:00");
    assert_eq!(format_mpris_time_us(65_000_000), "01:05");
    assert_eq!(format_mpris_time_us(3_661_000_000), "1:01:01");
    assert_eq!(
        format_mpris_elapsed_total(190_000_000, Some(120_000_000)),
        "02:00 / 02:00"
    );
    assert_eq!(
        format_mpris_elapsed_total(-5_000_000, Some(120_000_000)),
        "00:00 / 02:00"
    );
    assert_eq!(format_mpris_elapsed_total(12_000_000, None), "00:12 / 00:00");

    // Reject network URLs, remote hosts, data URIs, traversal, and non-image extensions
    assert_eq!(validate_local_art_path("https://example.com/art.png"), None);
    assert_eq!(validate_local_art_path("http://127.0.0.1/art.png"), None);
    assert_eq!(
        validate_local_art_path("data:image/png;base64,iVBORw0KGgo="),
        None
    );
    assert_eq!(validate_local_art_path("file://evil.host/tmp/art.png"), None);
    assert_eq!(validate_local_art_path("file:///tmp/../etc/passwd.png"), None);
    assert_eq!(validate_local_art_path("file:///tmp/art.png%00.jpg"), None);
    assert_eq!(validate_local_art_path("file:///tmp/not-an-image.txt"), None);
    assert_eq!(validate_local_art_path("file:///tmp"), None);

    // Valid temp local PNG with percent-encoded space
    let dir = std::env::temp_dir().join(format!("niridesk-art-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let img_path = dir.join("cover art.png");
    std::fs::write(&img_path, b"stub-png").unwrap();

    let url = format!("file://{}/cover%20art.png", dir.display());
    assert_eq!(validate_local_art_path(&url), Some(img_path.clone()));
    let localhost_url = format!("file://localhost{}/cover%20art.png", dir.display());
    assert_eq!(validate_local_art_path(&localhost_url), Some(img_path));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn album_art_cache_enforces_lru_4_and_clears_cleanly() {
    let mk_tex = |v: u8| {
        let bytes = glib::Bytes::from_owned(vec![v, v, v, 255]);
        gdk4::MemoryTexture::new(1, 1, gdk4::MemoryFormat::R8g8b8a8, &bytes, 4)
    };
    let mut cache = AlbumArtCache::default();
    for i in 0..4u8 {
        cache.insert(PathBuf::from(format!("/art/{i}.png")), mk_tex(i));
    }
    assert_eq!(cache.len(), ALBUM_ART_CACHE_CAP);
    // Touch entry 0 so entry 1 becomes LRU
    assert!(cache.get(std::path::Path::new("/art/0.png")).is_some());
    cache.insert(PathBuf::from("/art/4.png"), mk_tex(4));
    assert_eq!(cache.len(), ALBUM_ART_CACHE_CAP);
    assert!(cache.contains(std::path::Path::new("/art/0.png")));
    assert!(!cache.contains(std::path::Path::new("/art/1.png")));
    assert!(cache.contains(std::path::Path::new("/art/4.png")));
    cache.clear();
    assert_eq!(cache.len(), 0);
}

#[test]
fn per_app_mixer_signature_diff_and_copy_purity() {
    use niridesk_sys::SinkInputInfo;
    let sinks = vec![
        SinkInfo {
            index: 1,
            name: "speakers".to_string(),
            description: "Speakers".to_string(),
            volume_percent: 65,
            muted: false,
            is_default: true,
            icon_name: None,
            active_port: None,
            state: "RUNNING".to_string(),
        },
        SinkInfo {
            index: 2,
            name: "headphones".to_string(),
            description: "Headphones".to_string(),
            volume_percent: 50,
            muted: false,
            is_default: false,
            icon_name: None,
            active_port: None,
            state: "IDLE".to_string(),
        },
    ];
    let mk_stream = |vol: u16, muted: bool, sink_index: u32| SinkInputInfo {
        index: 42,
        sink_index,
        app_name: "Firefox".to_string(),
        binary_name: Some("firefox".to_string()),
        media_name: Some("Audio".to_string()),
        icon_name: Some("firefox".to_string()),
        pid: Some(1234),
        volume_percent: vol,
        muted,
        corked: false,
    };

    let s_a = compute_mixer_structure_signature(&[mk_stream(60, false, 1)], &sinks, false, UiLocale::ZhCn);
    let s_b = compute_mixer_structure_signature(&[mk_stream(90, true, 1)], &sinks, false, UiLocale::ZhCn);
    // Pure volume/mute changes MUST keep identical structural signature so sliders never rebuild mid-drag
    assert_eq!(s_a, s_b);
    let s_moved = compute_mixer_structure_signature(&[mk_stream(60, false, 2)], &sinks, false, UiLocale::ZhCn);
    assert_ne!(s_a, s_moved);
    let s_en = compute_mixer_structure_signature(&[mk_stream(60, false, 1)], &sinks, false, UiLocale::EnUs);
    assert_ne!(s_a, s_en);

    assert_eq!(format_stream_display_name(&mk_stream(60, false, 1)), "Firefox · Audio");
    assert_eq!(format_mixer_toggle_label(0, UiLocale::ZhCn), "应用");
    assert_eq!(format_mixer_toggle_label(3, UiLocale::ZhCn), "应用 3");
    assert_eq!(format_mixer_toggle_label(0, UiLocale::EnUs), "Apps");
    assert_eq!(format_mixer_toggle_label(3, UiLocale::EnUs), "Apps 3");
    assert_eq!(
        validate_single_language_copy(UiLocale::ZhCn, &format_mixer_toggle_label(2, UiLocale::ZhCn)),
        Ok(())
    );
    assert_eq!(
        validate_single_language_copy(UiLocale::EnUs, &format_mixer_toggle_label(2, UiLocale::EnUs)),
        Ok(())
    );
}

#[test]
fn quick_deck_mixer_mic_mute_and_mpris2_widgets_wire_and_stay_locale_pure() {
    use niridesk_sys::SinkInputInfo;
    crate::run_on_gtk_test_thread(move || {
        if !crate::init_gtk_test_display() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.QuickDeckW2CUnit")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();
        let store = StateStore::open_in_memory().unwrap();
        let mut model = ShellModel::new(true, store, UserDesktopState::default());
        let (ui_tx, mut ui_rx) = mpsc::unbounded_channel();
        let deck = QuickDeckSurface::new(&app, &model, ui_tx);

        // 1. Mic mute pill emits ToggleMicMute
        deck.audio_brightness.mic_mute_btn.emit_clicked();
        assert!(matches!(ui_rx.try_recv(), Ok(UiEvent::ToggleMicMute)));

        // 2. Empty per-app mixer state renders 0 stream rows and toggles cleanly
        assert_eq!(deck.audio_brightness.per_app_mixer.rendered_stream_count(), 0);
        assert!(!deck.audio_brightness.per_app_mixer.revealer.reveals_child());
        deck.audio_brightness.per_app_mixer.expand_btn.emit_clicked();
        assert!(deck.audio_brightness.per_app_mixer.revealer.reveals_child());
        assert!(!deck.audio_brightness.sink_revealer.reveals_child());

        // 3. Populate 2 sinks + 1 stream & verify .nd-user-content + mute/move events
        let set_sinks = |m: &mut ShellModel, loc: UiLocale| {
            m.audio.sinks = vec![
                SinkInfo {
                    index: 1,
                    name: "speakers".to_string(),
                    description: niridesk_design::tr(loc, "主扬声器", "Speakers").to_string(),
                    volume_percent: 65,
                    muted: false,
                    is_default: true,
                    icon_name: None,
                    active_port: None,
                    state: "RUNNING".to_string(),
                },
                SinkInfo {
                    index: 2,
                    name: "headphones".to_string(),
                    description: niridesk_design::tr(loc, "耳机输出", "Headphones").to_string(),
                    volume_percent: 40,
                    muted: false,
                    is_default: false,
                    icon_name: None,
                    active_port: None,
                    state: "IDLE".to_string(),
                },
            ];
        };
        let init_loc = model.locale();
        set_sinks(&mut model, init_loc);
        model.audio.sink_inputs = vec![SinkInputInfo {
            index: 77,
            sink_index: 1,
            app_name: "Spotify".to_string(),
            binary_name: Some("spotify".to_string()),
            media_name: Some("Music".to_string()),
            icon_name: Some("spotify".to_string()),
            pid: Some(555),
            volume_percent: 70,
            muted: false,
            corked: false,
        }];
        deck.sync_from_model(&model);
        assert_eq!(deck.audio_brightness.per_app_mixer.rendered_stream_count(), 1);

        // 4. Multi-player switcher hidden with 1 player, visible with 2 players
        let p1 = MprisTrackInfo {
            bus_name: "org.mpris.MediaPlayer2.spotify".to_string(),
            player_identity: "Spotify".to_string(),
            status: MprisPlaybackStatus::Playing,
            title: "Signal".to_string(),
            artist: "NiriDesk".to_string(),
            album: String::new(),
            art_url: None,
            length_us: Some(200_000_000),
            position_us: 45_000_000,
        };
        let p2 = MprisTrackInfo {
            bus_name: "org.mpris.MediaPlayer2.firefox.instance_1".to_string(),
            player_identity: "Firefox".to_string(),
            status: MprisPlaybackStatus::Paused,
            title: "Podcast".to_string(),
            artist: "Host".to_string(),
            album: String::new(),
            art_url: None,
            length_us: Some(600_000_000),
            position_us: 10_000_000,
        };
        deck.update_mpris_players(vec![p1.clone()], &model);
        assert!(!deck.media_telemetry.mpris_player_row.property::<bool>("visible"));
        assert!(deck.media_telemetry.mpris_scrubber_row.property::<bool>("visible"));

        deck.update_mpris_players(vec![p1, p2], &model);
        assert!(deck.media_telemetry.mpris_player_row.property::<bool>("visible"));
        deck.media_telemetry.mpris_player_btn.emit_clicked();
        match ui_rx.try_recv() {
            Ok(UiEvent::SelectMprisPlayer(bus)) => {
                assert_eq!(bus, "org.mpris.MediaPlayer2.firefox.instance_1");
            }
            _ => panic!("expected UiEvent::SelectMprisPlayer"),
        }

        // 5. Copy purity across both locales with populated mixer + multi-player MPRIS
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            model.snapshot.locale = loc;
            set_sinks(&mut model, loc);
            deck.sync_from_model(&model);
            let pairs = crate::surfaces::collect_widget_copy_strings(&deck.window);
            assert!(!pairs.is_empty());
            for (ctx, txt) in pairs {
                assert_eq!(
                    validate_single_language_copy(loc, &txt),
                    Ok(()),
                    "invalid {loc:?} copy at {ctx}: {txt:?}"
                );
            }
        }
    });
}

// ---------------------------------------------------------------------------
// Audio / Brightness Finite Clamping, Weak Refs & Untrusted Display Hardening
// ---------------------------------------------------------------------------

#[test]
fn clamp_deck_volume_pct_guards_non_finite_and_bounds() {
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(clamp_deck_volume_pct(bad), 0);
    }
    assert_eq!(clamp_deck_volume_pct(f64::MIN), 0);
    assert_eq!(clamp_deck_volume_pct(-50.0), 0);
    assert_eq!(clamp_deck_volume_pct(0.0), 0);
    assert_eq!(clamp_deck_volume_pct(0.4), 0);
    assert_eq!(clamp_deck_volume_pct(0.6), 1);
    assert_eq!(clamp_deck_volume_pct(64.5), 65);
    assert_eq!(clamp_deck_volume_pct(100.0), 100);
    assert_eq!(clamp_deck_volume_pct(149.6), 150);
    assert_eq!(clamp_deck_volume_pct(150.0), 150);
    assert_eq!(clamp_deck_volume_pct(999.0), 150);
    assert_eq!(clamp_deck_volume_pct(f64::MAX), 150);
}

#[test]
fn clamp_deck_brightness_pct_guards_non_finite_and_bounds() {
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(clamp_deck_brightness_pct(bad), 50);
    }
    assert_eq!(clamp_deck_brightness_pct(f64::MIN), 1);
    assert_eq!(clamp_deck_brightness_pct(-10.0), 1);
    assert_eq!(clamp_deck_brightness_pct(0.0), 1);
    assert_eq!(clamp_deck_brightness_pct(0.4), 1);
    assert_eq!(clamp_deck_brightness_pct(1.0), 1);
    assert_eq!(clamp_deck_brightness_pct(49.4), 49);
    assert_eq!(clamp_deck_brightness_pct(49.6), 50);
    assert_eq!(clamp_deck_brightness_pct(100.0), 100);
    assert_eq!(clamp_deck_brightness_pct(150.0), 100);
    assert_eq!(clamp_deck_brightness_pct(f64::MAX), 100);
}

#[test]
fn format_sink_row_label_sanitizes_bidi_controls_and_falls_back_cleanly() {
    let mk_sink = |name: &str, description: &str, vol: u16, is_default: bool| SinkInfo {
        index: 7,
        name: name.to_string(),
        description: description.to_string(),
        volume_percent: vol,
        muted: false,
        is_default,
        icon_name: None,
        active_port: None,
        state: "RUNNING".to_string(),
    };

    let (label, is_user) = format_sink_row_label(
        &mk_sink(
            "alsa_output.raw-id",
            "  \u{202E}Safe\r\n\tSink\u{2066}\x1B\u{FEFF}  ",
            250,
            true,
        ),
        UiLocale::EnUs,
    );
    assert_eq!(label, "● Safe Sink (150%)");
    assert!(is_user);

    // Pure Bidi/control description falls back to sanitized sink.name.
    let (name_fb, is_user) = format_sink_row_label(
        &mk_sink("usb\nheadset\u{202E}", "\u{202E}\u{2066}\x07\n", 80, false),
        UiLocale::ZhCn,
    );
    assert_eq!(name_fb, "○ usb headset (80%)");
    assert!(is_user);

    // Both description and name stripped -> pure single-language localized fallback.
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let (generic, is_user) = format_sink_row_label(
            &mk_sink("\u{202E}\x00", "\u{FEFF}\x1B\t", 40, false),
            loc,
        );
        assert!(!is_user);
        assert_eq!(validate_single_language_copy(loc, &generic), Ok(()));
    }

    // Oversized descriptions are bounded cleanly with an ellipsis.
    let long_desc = "A".repeat(120);
    let (bounded, is_user) =
        format_sink_row_label(&mk_sink("raw", &long_desc, 50, false), UiLocale::EnUs);
    assert!(is_user);
    assert!(bounded.contains('…'));
    assert!(bounded.chars().count() < 80);
}

#[test]
fn format_stream_display_name_sanitizes_bidi_controls_and_bounds() {
    use niridesk_sys::SinkInputInfo;
    let mk = |app: &str, bin: Option<&str>, media: Option<&str>| SinkInputInfo {
        index: 99,
        sink_index: 1,
        app_name: app.to_string(),
        binary_name: bin.map(str::to_string),
        media_name: media.map(str::to_string),
        icon_name: None,
        pid: None,
        volume_percent: 75,
        muted: false,
        corked: false,
    };

    assert_eq!(
        format_stream_display_name(&mk(
            "Fire\r\nfox\u{202E}\u{FEFF}",
            Some("firefox"),
            Some("\tLive\x1B\u{2066}\nAudio")
        )),
        "Fire fox · Live Audio"
    );
    assert_eq!(
        format_stream_display_name(&mk("\u{202E}\x07\n", Some("  mpv\tbin\u{2067} "), None)),
        "mpv bin"
    );
    assert_eq!(
        format_stream_display_name(&mk("\u{202E}\x00", Some("\u{FEFF}\n"), Some("\x1B"))),
        "#99"
    );
    assert_eq!(
        format_stream_display_name(&mk("Firefox", Some("firefox"), Some("firefox"))),
        "Firefox"
    );

    let long_app = "B".repeat(90);
    let long_media = "C".repeat(80);
    let rendered = format_stream_display_name(&mk(&long_app, None, Some(&long_media)));
    let mut parts = rendered.split(" · ");
    let app_part = parts.next().unwrap();
    let media_part = parts.next().unwrap();
    assert!(parts.next().is_none());
    assert!(app_part.ends_with('…') && app_part.chars().count() <= 48);
    assert!(media_part.ends_with('…') && media_part.chars().count() <= 32);
}

#[test]
fn quick_deck_overamp_weak_ref_and_slider_clamping() {
    crate::run_on_gtk_test_thread(move || {
        if !crate::init_gtk_test_display() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.QuickDeckOverampWeakUnit")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();
        let store = StateStore::open_in_memory().unwrap();
        let mut model = ShellModel::new(true, store, UserDesktopState::default());
        model.snapshot.audio_volume_percent = 200;
        model.snapshot.brightness_percent = 0;
        model.brightness_available = true;
        let (ui_tx, mut ui_rx) = mpsc::unbounded_channel();
        let deck = QuickDeckSurface::new(&app, &model, ui_tx);

        deck.sync_from_model(&model);
        assert_eq!(deck.audio_brightness.vol_scale.value(), 150.0);
        assert_eq!(deck.audio_brightness.vol_value_label.text().as_str(), "150%");
        assert_eq!(deck.audio_brightness.brightness.scale.value(), 1.0);
        assert_eq!(deck.audio_brightness.brightness.label.text().as_str(), "0%");

        deck.audio_brightness.overamp_btn.emit_clicked();
        assert!(matches!(ui_rx.try_recv(), Ok(UiEvent::SetOveramp(true))));
        assert_eq!(deck.audio_brightness.vol_scale.adjustment().upper(), 150.0);

        let vol_weak = deck.audio_brightness.vol_scale.downgrade();
        let overamp_weak = deck.audio_brightness.overamp_btn.downgrade();
        let win = deck.window.clone();
        drop(deck);
        win.destroy();
        drop(win);
        assert!(vol_weak.upgrade().is_none());
        assert!(overamp_weak.upgrade().is_none());
    });
}

#[test]
fn quick_deck_untrusted_sink_preserves_raw_id_and_copy_purity() {
    use niridesk_sys::SinkInputInfo;
    crate::run_on_gtk_test_thread(move || {
        if !crate::init_gtk_test_display() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.QuickDeckSinkSanitizeUnit")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();
        let store = StateStore::open_in_memory().unwrap();
        let mut model = ShellModel::new(true, store, UserDesktopState::default());
        let raw_sink_id = "alsa_output.pci-0000_00_1f.3.analog-stereo";
        model.audio.sinks = vec![SinkInfo {
            index: 1,
            name: raw_sink_id.to_string(),
            description: "Built-in\r\n\u{202E}Audio\x1B".to_string(),
            volume_percent: 220,
            muted: false,
            is_default: true,
            icon_name: None,
            active_port: None,
            state: "RUNNING".to_string(),
        }];
        model.audio.sink_inputs = vec![SinkInputInfo {
            index: 77,
            sink_index: 1,
            app_name: "Player\u{202E}\nName".to_string(),
            binary_name: Some("player".to_string()),
            media_name: Some("\tTrack\x07".to_string()),
            icon_name: None,
            pid: Some(42),
            volume_percent: 250,
            muted: false,
            corked: false,
        }];
        let (ui_tx, mut ui_rx) = mpsc::unbounded_channel();
        let deck = QuickDeckSurface::new(&app, &model, ui_tx);

        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            model.snapshot.locale = loc;
            deck.sync_from_model(&model);
            let pairs = crate::surfaces::collect_widget_copy_strings(&deck.window);
            assert!(!pairs.is_empty());
            for (ctx, txt) in pairs {
                assert_eq!(
                    validate_single_language_copy(loc, &txt),
                    Ok(()),
                    "invalid {loc:?} copy at {ctx}: {txt:?}"
                );
            }
        }

        let sink_btn = deck
            .audio_brightness
            .sink_revealer
            .child()
            .and_then(|c| c.downcast::<gtk4::Box>().ok())
            .and_then(|b| b.first_child())
            .and_then(|w| w.downcast::<gtk4::Button>().ok())
            .unwrap();
        assert!(sink_btn.has_css_class("nd-user-content"));
        assert_eq!(
            sink_btn.tooltip_text().as_deref(),
            Some("● Built-in Audio (150%)")
        );
        sink_btn.emit_clicked();
        match ui_rx.try_recv() {
            Ok(UiEvent::PreviewAudio(niridesk_sys::audio::AudioAction::SelectOutput(id))) => {
                assert_eq!(id, raw_sink_id)
            }
            _ => panic!("expected simulated default output selection with raw sink name"),
        }
    });
}


#[test]
fn deck_reads_only_on_demand_and_pins_the_display_of_slider_events() {
    crate::run_on_gtk_test_thread(move || {
        if !crate::init_gtk_test_display() {
            return;
        }
        let store = StateStore::open_in_memory().unwrap();
        let mut m = ShellModel::new(true, store, UserDesktopState::default());
        m.ephemeral = false;
        m.brightness_available = false;
        m.snapshot.brightness_percent = u8::MAX;
        let (tx, mut rx) = mpsc::unbounded_channel();
        let sup = std::rc::Rc::new(std::cell::Cell::new(true));
        let controls = super::super::brightness_controls::Controls::build(&tx, &sup);
        controls.sync(&m);
        assert!(rx.try_recv().is_err());
        assert_eq!(controls.label.text(), "—");
        assert!(!controls.scale.is_sensitive());
        controls.read.emit_clicked();
        assert!(matches!(rx.try_recv(), Ok(UiEvent::RefreshBrightness)));
        m.brightness_live.result = Err(niridesk_sys::BrightnessError::Ambiguous);
        controls.sync(&m);
        controls.read.emit_clicked();
        assert!(
            matches!(rx.try_recv(), Ok(UiEvent::OpenStudioCard { card_id, .. }) if card_id == "display-luminance")
        );
        m.brightness_available = true;
        m.brightness_live.target = Some([12; 32]);
        m.snapshot.brightness_percent = 32;
        controls.sync(&m);
        assert!(rx.try_recv().is_err());
        assert!(controls.scale.is_sensitive());
        sup.set(false);
        controls.scale.set_value(50.0);
        assert!(
            matches!(rx.try_recv(), Ok(UiEvent::SetBrightnessPercent(Some(key), 50)) if key == [12;32])
        );
        // A change of slider position cannot substitute for a hardware receipt.
        assert_eq!(controls.label.text(), "32%");
    });
}
