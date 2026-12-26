//! Unit tests for `niridesk_sys::dbus_services` (NM security, MPRIS selection, PerfOrchestrator, Polkit parsing).

use super::bluez::*;
use super::mpris_client::*;
use super::network_manager::*;
use super::polkit_agent::*;
use super::power_logind::*;
use crate::audio::AudioController;
use crate::niri::NiriWindow;
use niridesk_ipc::PerfMode;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

    use crate::niri::NiriWindowLayout;

    fn dummy_window(app_id: &str, title: &str) -> NiriWindow {
        NiriWindow {
            id: 1,
            title: Some(title.into()),
            app_id: Some(app_id.into()),
            pid: Some(1234),
            workspace_id: Some(1),
            is_focused: true,
            is_floating: false,
            is_urgent: false,
            layout: NiriWindowLayout::default(),
            focus_timestamp: None,
        }
    }

    #[test]
    fn gaming_window_matcher_detects_games_and_excludes_wallpaper_engine_431960() {
        assert!(matches_gaming_window(
            &dummy_window("steam_app_1245620", "ELDEN RING"),
            &[]
        ));
        assert!(matches_gaming_window(&dummy_window("cs2", "Counter-Strike 2"), &[]));
        assert!(matches_gaming_window(
            &dummy_window("AzurPromilia.exe", "蓝色星原：旅谣"),
            &[]
        ));
        // Wallpaper Engine (`steam_app_431960`), `niridesk-wallpaperd`, and `mpvpaper` MUST NOT trigger Gaming mode!
        assert!(!matches_gaming_window(
            &dummy_window("steam_app_431960", "Wallpaper Engine"),
            &[]
        ));
        assert!(!matches_gaming_window(
            &dummy_window("niridesk-wallpaperd", "NiriDesk Wallpaper"),
            &[]
        ));
        assert!(!matches_gaming_window(
            &dummy_window("niridesk-wallpaper", "Wallpaper"),
            &[]
        ));
        assert!(!matches_gaming_window(
            &dummy_window("mpvpaper", "mpvpaper"),
            &[]
        ));
        assert!(!matches_gaming_window(
            &dummy_window("antigravity", "Rust Workspace"),
            &[]
        ));
        assert!(is_excluded_mpris_bus_name(
            "org.mpris.MediaPlayer2.niridesk-wallpaperd"
        ));
        assert!(is_excluded_mpris_bus_name(
            "org.mpris.MediaPlayer2.mpvpaper.instance123"
        ));
        assert!(!is_excluded_mpris_bus_name(
            "org.mpris.MediaPlayer2.spotify"
        ));
        assert!(!is_excluded_mpris_bus_name(
            "org.mpris.MediaPlayer2.firefox.instance_1_42"
        ));
    }

    #[tokio::test]
    async fn perf_orchestrator_respects_auto_dynamic_toggle() {
        let policy = PerfPolicyConfig {
            work_mode: PerfMode::Performance,
            auto_dynamic: false,
            ..PerfPolicyConfig::default()
        };
        let mut orch = PerfOrchestrator::new(None, None, AudioController::new(false), policy);

        let game = dummy_window("cs2", "Counter-Strike 2");
        let desktop = dummy_window("antigravity", "Rust Workspace");

        // When `auto_dynamic` is OFF, focusing a game MUST NOT switch to Gaming mode.
        assert!(orch.on_focused_window_changed(Some(&game)).await.is_none());
        assert_eq!(orch.current_mode(), PerfMode::Performance);

        // When `auto_dynamic` is ON, focusing a game elevates to Gaming mode and exiting restores `work_mode`.
        orch.set_auto_enabled(true);
        let entered = orch
            .on_focused_window_changed(Some(&game))
            .await
            .expect("should auto-enter Gaming mode when auto_dynamic is enabled");
        assert_eq!(entered.mode, PerfMode::Gaming);
        assert!(entered.auto_triggered);
        assert_eq!(orch.current_mode(), PerfMode::Gaming);

        let exited = orch
            .on_focused_window_changed(Some(&desktop))
            .await
            .expect("should restore work_mode when leaving game");
        assert_eq!(exited.mode, PerfMode::Performance);
        assert_eq!(orch.current_mode(), PerfMode::Performance);

        // Turning `auto_dynamic` back OFF prevents any further automatic switch to Gaming mode.
        orch.set_auto_enabled(false);
        assert!(orch.on_focused_window_changed(Some(&game)).await.is_none());
        assert_eq!(orch.current_mode(), PerfMode::Performance);
    }

    #[tokio::test]
    async fn polkit_helper_conversation_driver_handles_prompt_and_success() {
        let (client_sock, server_sock) = UnixStream::pair().unwrap();
        let server_task = tokio::spawn(async move {
            let (r, mut w) = server_sock.into_split();
            let mut br = BufReader::new(r);
            w.write_all(b"PAM_TEXT_INFO Authenticating sample-user\nPAM_PROMPT_ECHO_OFF Password: \n")
                .await
                .unwrap();
            w.flush().await.unwrap();
            let mut pw = String::new();
            br.read_line(&mut pw).await.unwrap();
            if pw.trim() == "nd-pass-42" {
                w.write_all(b"SUCCESS\n").await.unwrap();
            } else {
                w.write_all(b"PAM_ERROR_MSG Wrong password\nFAILURE\n")
                    .await
                    .unwrap();
            }
            w.flush().await.unwrap();
        });

        let (cr, cw) = client_sock.into_split();
        let outcome =
            drive_polkit_helper_conversation(BufReader::new(cr), cw, b"nd-pass-42")
                .await
                .unwrap();
        server_task.await.unwrap();
        assert!(outcome.authorized);
        assert_eq!(outcome.info_messages, vec!["Authenticating sample-user"]);
    }

    #[tokio::test]
    async fn queries_live_system_and_session_dbus_services_readonly() {
        if let Ok(nm) = NetworkManagerClient::connect_system().await
            && let Ok(st) = nm.status().await
        {
            assert!(st.nm_state > 0);
        }

        if let Ok(bz) = BluezClient::connect_system().await {
            let _ = bz.snapshot().await;
        }

        if let Ok(ppd) = PowerProfilesClient::connect_system().await
            && let Ok(active) = ppd.active_profile().await
        {
            assert!(
                matches!(active.as_str(), "power-saver" | "balanced" | "performance"),
                "unexpected PPD profile: {active}"
            );
        }

        if let Ok(mpris) = MprisController::connect_session().await {
            let _ = mpris.list_tracks().await;
        }
    }

    #[tokio::test]
    async fn authenticate_polkit_cookie_rejects_cr_nl_and_nul_bytes() {
        assert!(authenticate_polkit_cookie("alice\r", "cookie", b"pw".to_vec()).await.is_err());
        assert!(authenticate_polkit_cookie("alice", "cookie\0x", b"pw".to_vec()).await.is_err());
        assert!(authenticate_polkit_cookie("alice", "cookie", b"pw\r\n".to_vec()).await.is_err());
        assert!(authenticate_polkit_cookie("alice", "cookie", b"pw\0".to_vec()).await.is_err());
    }

    #[tokio::test]
    async fn manual_gaming_mode_exit_restores_auto_enabled_dnd() {
        let policy = PerfPolicyConfig {
            work_mode: PerfMode::Balanced,
            auto_dynamic: false,
            gaming_vrr: false,
            gaming_low_latency_audio: false,
            gaming_auto_dnd: true,
            gaming_mute_wallpaper: false,
            gaming_pause_wallpaper: false,
            custom_game_app_ids: Vec::new(),
        };
        let mut orch = PerfOrchestrator::new(None, None, AudioController::new(false), policy);
        let entered = orch.apply_mode(PerfMode::Gaming, false).await;
        assert_eq!(entered.recommended_dnd, Some(true));

        let exited = orch.apply_mode(PerfMode::Balanced, false).await;
        assert_eq!(
            exited.recommended_dnd,
            Some(false),
            "manually leaving Gaming must restore DND back to false when Gaming enabled it"
        );
    }

    #[test]
    fn mpris_seek_clamping_selection_fallback_and_cycling() {
        assert_eq!(clamp_mpris_seek_position_us(-5_000_000, Some(180_000_000)), 0);
        assert_eq!(
            clamp_mpris_seek_position_us(42_000_000, Some(180_000_000)),
            42_000_000
        );
        assert_eq!(
            clamp_mpris_seek_position_us(999_000_000, Some(180_000_000)),
            180_000_000
        );
        assert_eq!(clamp_mpris_seek_position_us(999_000_000, None), 999_000_000);
        assert_eq!(clamp_mpris_seek_position_us(-10, Some(0)), 0);

        let mk = |bus: &str, id: &str, status: MprisPlaybackStatus, title: &str| MprisTrackInfo {
            bus_name: bus.to_string(),
            player_identity: id.to_string(),
            title: title.to_string(),
            artist: String::new(),
            album: String::new(),
            art_url: None,
            status,
            position_us: 0,
            length_us: Some(120_000_000),
        };
        let tracks = vec![
            mk(
                "org.mpris.MediaPlayer2.spotify",
                "Spotify",
                MprisPlaybackStatus::Playing,
                "Track A",
            ),
            mk(
                "org.mpris.MediaPlayer2.niridesk-wallpaperd",
                "wallpaperd",
                MprisPlaybackStatus::Playing,
                "BG",
            ),
            mk(
                "org.mpris.MediaPlayer2.firefox.instance_1",
                "Firefox",
                MprisPlaybackStatus::Paused,
                "Track B",
            ),
        ];

        assert_eq!(
            select_mpris_track(&[], Some("org.mpris.MediaPlayer2.spotify")),
            None
        );
        assert_eq!(
            select_mpris_track(&tracks, Some("org.mpris.MediaPlayer2.firefox.instance_1"))
                .map(|t| t.player_identity.as_str()),
            Some("Firefox")
        );
        // Excluded wallpaper renderer & disappeared bus both fall back to primary active player
        assert_eq!(
            select_mpris_track(&tracks, Some("org.mpris.MediaPlayer2.niridesk-wallpaperd"))
                .map(|t| t.player_identity.as_str()),
            Some("Spotify")
        );
        assert_eq!(
            select_mpris_track(&tracks, Some("org.mpris.MediaPlayer2.gone"))
                .map(|t| t.player_identity.as_str()),
            Some("Spotify")
        );

        assert_eq!(
            cycle_mpris_player_bus(&tracks, Some("org.mpris.MediaPlayer2.spotify"), 1).as_deref(),
            Some("org.mpris.MediaPlayer2.firefox.instance_1")
        );
        assert_eq!(
            cycle_mpris_player_bus(&tracks, Some("org.mpris.MediaPlayer2.firefox.instance_1"), 1)
                .as_deref(),
            Some("org.mpris.MediaPlayer2.spotify")
        );
        assert_eq!(
            cycle_mpris_player_bus(&tracks, Some("org.mpris.MediaPlayer2.spotify"), -1).as_deref(),
            Some("org.mpris.MediaPlayer2.firefox.instance_1")
        );
        assert_eq!(cycle_mpris_player_bus(&[], None, 1), None);
    }

    #[test]
    fn dbus_sanitizers_strip_all_17_bidi_chars_and_bound_fields() {
        use super::{clamp_percent_u8, is_bidi_or_format_char, sanitize_bounded_url, sanitize_display_text};

        let bidi_17 = [
            '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}',
            '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}',
            '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}', '\u{FEFF}',
        ];
        for ch in bidi_17 {
            assert!(is_bidi_or_format_char(ch), "expected bidi/format for {ch:?}");
            assert_eq!(sanitize_display_text(&format!("a{ch}b"), 16), "ab");
        }
        assert_eq!(sanitize_display_text("  Hi\t\n\r\x1B\x07world  ", 32), "Hi world");
        assert_eq!(sanitize_display_text("abcdefg", 5), "abcd…");
        assert_eq!(sanitize_display_text("abc", 0), "");

        assert_eq!(
            sanitize_bounded_url("https://example.com/art.jpg", 128).as_deref(),
            Some("https://example.com/art.jpg")
        );
        assert_eq!(
            sanitize_bounded_url("http://example.com/a.png", 128).as_deref(),
            Some("http://example.com/a.png")
        );
        assert_eq!(
            sanitize_bounded_url("file:///tmp/cover.png", 128).as_deref(),
            Some("file:///tmp/cover.png")
        );
        for bad_url in [
            "",
            "javascript:alert(1)",
            "data:image/svg+xml;base64,AAAA",
            "ftp://example.com/a.png",
            "https://example.com/a b.png",
            "https://example.com/\u{202E}art.png",
            "https://example.com/\nart.png",
        ] {
            assert_eq!(sanitize_bounded_url(bad_url, 128), None, "url={bad_url:?}");
        }
        assert_eq!(sanitize_bounded_url("https://example.com/long", 12), None);

        assert_eq!(clamp_percent_u8(0), 0);
        assert_eq!(clamp_percent_u8(73), 73);
        assert_eq!(clamp_percent_u8(100), 100);
        assert_eq!(clamp_percent_u8(101), 100);
        assert_eq!(clamp_percent_u8(u8::MAX), 100);
    }

    #[test]
    fn wifi_bluez_and_mpris_validators_and_track_sanitizer() {
        use std::collections::HashMap;
        use zbus::{OwnedVariant, Variant};

        assert_eq!(sanitize_wifi_ssid("Home\t\u{202E}WiFi\x1B!".as_bytes()), "Home WiFi!");
        assert!(is_valid_wifi_ssid("HomeWiFi"));
        assert!(!is_valid_wifi_ssid(""));
        assert!(!is_valid_wifi_ssid("bad\u{202E}ssid"));
        assert!(!is_valid_wifi_ssid("bad\0ssid"));
        assert!(!is_valid_wifi_ssid(&"x".repeat(33)));

        assert!(is_valid_bluez_path("/org/bluez/hci0/dev_AA_BB_CC_DD_EE_FF"));
        assert!(!is_valid_bluez_path("/org/freedesktop/NetworkManager"));
        assert!(!is_valid_bluez_path("/org/bluez/hci0/\u{202E}dev"));
        assert!(!is_valid_bluez_path("/org/bluez/hci0/bad\npath"));
        assert!(!is_valid_bluez_path(&format!("/org/bluez/{}", "a".repeat(260))));

        assert!(is_valid_mpris_bus_name("org.mpris.MediaPlayer2.spotify"));
        assert!(!is_valid_mpris_bus_name("org.freedesktop.DBus"));
        assert!(!is_valid_mpris_bus_name("org.mpris.MediaPlayer2.mpvpaper"));
        assert!(!is_valid_mpris_bus_name("org.mpris.MediaPlayer2.bad\u{2066}name"));

        let mut meta: HashMap<String, OwnedVariant> = HashMap::new();
        meta.insert(
            "xesam:title".into(),
            Variant::from("Track\t\u{202E}One\x07").try_to_owned().unwrap(),
        );
        meta.insert(
            "xesam:artist".into(),
            Variant::from((0..20).map(|i| format!("A{i}")).collect::<Vec<_>>())
                .try_to_owned()
                .unwrap(),
        );
        meta.insert(
            "mpris:artUrl".into(),
            Variant::from("javascript:alert(1)").try_to_owned().unwrap(),
        );
        meta.insert("mpris:length".into(), Variant::from(-500_i64).try_to_owned().unwrap());

        let track = build_sanitized_mpris_track(
            "org.mpris.MediaPlayer2.spotify".into(),
            "Spotify".into(),
            "Playing",
            -999,
            &meta,
        );
        assert_eq!(track.title, "Track One");
        assert_eq!(track.artist.split(", ").count(), 16);
        assert_eq!(track.art_url, None);
        assert_eq!(track.position_us, 0);
        assert_eq!(track.length_us, None);
    }

    #[tokio::test]
    async fn dbus_timeout_wrapper_returns_ok_and_rejects_stalled_future() {
        use std::time::Duration;
        use super::{DbusServiceError, with_dbus_timeout};

        let ok = with_dbus_timeout(Duration::from_millis(200), "fast op", async { Ok(7_u32) })
            .await
            .expect("fast op succeeds");
        assert_eq!(ok, 7);

        let err = with_dbus_timeout(Duration::from_millis(20), "hung daemon", async {
            tokio::time::sleep(Duration::from_secs(5)).await;
            Ok(())
        })
        .await
        .expect_err("stalled future must time out");
        assert!(matches!(err, DbusServiceError::Rejected(msg) if msg.contains("timed out")));
    }
