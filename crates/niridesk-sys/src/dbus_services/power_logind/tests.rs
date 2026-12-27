//! Focused pure-Rust unit tests for `dbus_services::power_logind`.
//!
//! ## What This Module Owns
//! - Compile-time invariants, canonical 17-character Unicode Bidi/invisible-format checks,
//!   exhaustive 65-code-point C0/DEL/C1 control and Unicode whitespace rejection matrices for
//!   `is_valid_logind_session_id` and `is_valid_ppd_profile`, UTF-8 byte-cap boundary checks,
//!   `PerfPolicyConfig` / `PerfTransitionOutcome` serde round-trips and malformed-JSON rejection,
//!   `matches_gaming_window` precedence & pattern matrices, and strictly side-effect-free
//!   `PerfOrchestrator` guards.
//!
//! ## What This Module Does NOT Own
//! - Live `systemd-logind`, `power-profiles-daemon`, Niri IPC, or PipeWire mutations
//!   (`AudioController::set_pipewire_force_quantum` shells out to `pw-metadata`, so tests never
//!   invoke `apply_mode` or trigger an auto-gaming transition).
//! - Zero hardcoded host paths, zero `env::set_var`, and zero GTK display requirements.

use niridesk_ipc::PerfMode;

use super::logind::is_valid_logind_session_id;
use super::power_profiles::is_valid_ppd_profile;
use super::{PerfOrchestrator, PerfPolicyConfig, PerfTransitionOutcome, matches_gaming_window};
use crate::audio::AudioController;
use crate::niri::{NiriWindow, NiriWindowLayout};

type GameMatchCase = (Option<&'static str>, Option<&'static str>, &'static [&'static str], bool);

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const UNICODE_WHITESPACE: [char; 17] = [
    ' ', '\t', '\n', '\x0B', '\x0C', '\r', '\u{0085}', '\u{00A0}', '\u{1680}', '\u{2000}',
    '\u{2003}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
];

const fn bidi_table_is_strictly_sorted() -> bool {
    let mut i = 1;
    while i < ALL_17_BIDI_CHARS.len() {
        if ALL_17_BIDI_CHARS[i] as u32 <= ALL_17_BIDI_CHARS[i - 1] as u32 {
            return false;
        }
        i += 1;
    }
    true
}

fn c0_del_c1_controls() -> Vec<char> {
    (0x00_u8..=0x1F)
        .chain(std::iter::once(0x7F_u8))
        .chain(0x80_u8..=0x9F)
        .map(char::from)
        .collect()
}

fn mk_window(app_id: Option<&str>, title: Option<&str>) -> NiriWindow {
    NiriWindow {
        id: 1,
        title: title.map(ToOwned::to_owned),
        app_id: app_id.map(ToOwned::to_owned),
        pid: Some(42),
        workspace_id: Some(1),
        is_focused: true,
        is_floating: false,
        is_urgent: false,
        layout: NiriWindowLayout::default(),
        focus_timestamp: None,
    }
}

#[test]
fn compile_time_invariants_and_canonical_tables_hold() {
    const {
        assert!(ALL_17_BIDI_CHARS.len() == 17);
        assert!(UNICODE_WHITESPACE.len() == 17);
        assert!(bidi_table_is_strictly_sorted());
        assert!(PerfMode::Gaming.pipewire_quantum() > 0);
        assert!(PerfMode::Performance.pipewire_quantum() > 0);
    }
    assert_eq!(c0_del_c1_controls().len(), 65);
    assert!(
        UNICODE_WHITESPACE
            .iter()
            .copied()
            .all(char::is_whitespace)
    );
}

#[test]
fn perf_policy_and_outcome_roundtrip_and_reject_malformed_json() {
    let default_policy = PerfPolicyConfig::default();
    assert_eq!(default_policy.work_mode, PerfMode::Balanced);
    assert!(default_policy.auto_dynamic);
    assert!(default_policy.gaming_vrr);
    assert!(default_policy.gaming_low_latency_audio);
    assert!(default_policy.gaming_auto_dnd);
    assert!(default_policy.gaming_mute_wallpaper);
    assert!(default_policy.gaming_pause_wallpaper);
    assert!(default_policy.custom_game_app_ids.is_empty());

    for mode in [
        PerfMode::Eco,
        PerfMode::Balanced,
        PerfMode::Performance,
        PerfMode::Gaming,
    ] {
        let policy = PerfPolicyConfig {
            work_mode: mode,
            auto_dynamic: mode != PerfMode::Eco,
            gaming_vrr: false,
            gaming_low_latency_audio: false,
            gaming_auto_dnd: false,
            gaming_mute_wallpaper: false,
            gaming_pause_wallpaper: false,
            custom_game_app_ids: vec!["org.example.Game".into(), "鸣潮".into()],
        };
        let encoded = serde_json::to_string(&policy).expect("serialize PerfPolicyConfig");
        let decoded: PerfPolicyConfig =
            serde_json::from_str(&encoded).expect("deserialize PerfPolicyConfig");
        assert_eq!(decoded, policy);
    }

    for (dnd, quantum, outputs) in [
        (Some(true), Some(512), vec!["DP-1".to_string()]),
        (Some(false), Some(256), vec!["DP-1".into(), "HDMI-A-1".into()]),
        (None, None, Vec::new()),
    ] {
        let outcome = PerfTransitionOutcome {
            mode: PerfMode::Gaming,
            auto_triggered: true,
            ppd_profile: "performance".to_string(),
            pipewire_force_quantum: quantum,
            vrr_touched_outputs: outputs,
            recommended_dnd: dnd,
            pause_wallpaper: dnd == Some(true),
            mute_wallpaper: dnd == Some(true),
        };
        let out_json = serde_json::to_string(&outcome).expect("serialize PerfTransitionOutcome");
        let out_decoded: PerfTransitionOutcome =
            serde_json::from_str(&out_json).expect("deserialize PerfTransitionOutcome");
        assert_eq!(out_decoded, outcome);
    }

    for bad_json in [
        "",
        "{}",
        r#"{"work_mode":"Turbo"}"#,
        r#"{"work_mode":"Balanced","auto_dynamic":"yes"}"#,
        "{truncated",
    ] {
        assert!(
            serde_json::from_str::<PerfPolicyConfig>(bad_json).is_err(),
            "bad PerfPolicyConfig json={bad_json:?}"
        );
        assert!(
            serde_json::from_str::<PerfTransitionOutcome>(bad_json).is_err(),
            "bad PerfTransitionOutcome json={bad_json:?}"
        );
    }
}

#[test]
fn gaming_window_matcher_matrix_covers_exclusions_custom_builtins_and_cjk() {
    let cases: &[GameMatchCase] = &[
        // Empty / whitespace-only windows
        (None, None, &[], false),
        (Some("   "), Some("\t\u{3000}"), &[], false),
        // Exclusions take precedence even over matching custom rules
        (Some("steam"), Some("Steam"), &["steam"], false),
        (Some("  STEAM  "), Some("Steam"), &["steam"], false),
        (Some("steam_app_431960"), Some("Wallpaper Engine"), &["steam_app_431960"], false),
        (Some("linux-wallpaperengine"), Some("bg"), &["wallpaper"], false),
        (Some("com.example.WallpaperEngine"), Some("bg"), &["wallpaper"], false),
        (Some("niridesk-wallpaperd"), Some("bg"), &["niridesk"], false),
        (Some("niridesk-wallpaper"), Some("bg"), &["niridesk"], false),
        (Some("mpvpaper"), Some("bg"), &["mpvpaper"], false),
        (Some("org.example.mpvpaper"), Some("bg"), &["mpvpaper"], false),
        // Exact exclusion for `niridesk-wallpaper` does not exclude unrelated prefixes
        (Some("niridesk-wallpaper-custom"), None, &["custom"], true),
        // Empty custom rules must not match arbitrary windows
        (Some("firefox"), Some("Docs"), &[""], false),
        // Case-insensitive custom substring match applies to `app_id` only (not `title`)
        (Some("org.example.myindiegame"), Some("Play"), &["MyIndieGame"], true),
        (Some("firefox"), Some("MyIndieGame Wiki"), &["MyIndieGame"], false),
        // Built-in patterns (case-insensitive)
        (Some("steam_app_730"), None, &[], true),
        (Some("STEAM_APP_1245620"), None, &[], true),
        (Some("steam_proton_experimental"), None, &[], true),
        (Some("gamescope"), None, &[], true),
        (Some("cs2"), None, &[], true),
        (Some("cs2-helper"), None, &[], false),
        (Some("dota2"), None, &[], true),
        (Some("Minecraft Launcher"), None, &[], true),
        (Some("PrismLauncher"), None, &[], true),
        (Some("AzurPromiliaClient"), None, &[], true),
        (Some("NTEGame.bin"), None, &[], true),
        (Some("Game-Client-Win64-Shipping"), None, &[], true),
        (Some("StarRail"), None, &[], true),
        (Some("GenshinImpact"), None, &[], true),
        (Some("ZenlessZoneZero"), None, &[], true),
        (Some("launcher.exe"), None, &[], true),
        (Some("Game.EXE"), None, &[], true),
        (Some("exe.launcher"), None, &[], false),
        // CJK title fallbacks (standalone and embedded)
        (None, Some("鸣潮"), &[], true),
        (Some("other"), Some("异环 - Beta"), &[], true),
        (Some("other"), Some("蓝色星原：旅谣"), &[], true),
        (Some("other"), Some("普通办公文档"), &[], false),
    ];

    for &(app_id, title, custom, expected) in cases {
        let custom_vec: Vec<String> = custom.iter().map(|s| (*s).to_string()).collect();
        assert_eq!(
            matches_gaming_window(&mk_window(app_id, title), &custom_vec),
            expected,
            "app_id={app_id:?} title={title:?} custom={custom:?}"
        );
    }
}

#[tokio::test]
async fn perf_orchestrator_accessors_and_noop_focus_events() {
    for initial_mode in [
        PerfMode::Eco,
        PerfMode::Balanced,
        PerfMode::Performance,
        PerfMode::Gaming,
    ] {
        let policy = PerfPolicyConfig {
            work_mode: initial_mode,
            auto_dynamic: true,
            ..PerfPolicyConfig::default()
        };
        let mut orch = PerfOrchestrator::new(None, None, AudioController::new(false), policy);
        assert_eq!(orch.current_mode(), initial_mode);
        assert!(orch.is_auto_enabled());

        assert!(orch.on_focused_window_changed(None).await.is_none());
        assert!(
            orch.on_focused_window_changed(Some(&mk_window(Some("firefox"), Some("Browser"))))
                .await
                .is_none()
        );
        // Wallpaper Engine must remain a no-op even while `auto_dynamic` is enabled.
        assert!(
            orch.on_focused_window_changed(Some(&mk_window(
                Some("steam_app_431960"),
                Some("Wallpaper Engine")
            )))
            .await
            .is_none()
        );
        assert_eq!(orch.current_mode(), initial_mode);

        orch.set_auto_enabled(false);
        assert!(!orch.is_auto_enabled());
        assert!(
            orch.on_focused_window_changed(Some(&mk_window(Some("cs2"), Some("CS2"))))
                .await
                .is_none()
        );
        assert_eq!(orch.current_mode(), initial_mode);
    }
}

#[test]
fn logind_session_id_and_ppd_profile_validators_reject_bidi_controls_whitespace_and_over_cap() {
    // Valid baseline & exact byte-length boundaries
    assert!(is_valid_logind_session_id("c2"));
    assert!(is_valid_logind_session_id("12"));
    assert!(is_valid_logind_session_id("session-1_a.b"));
    assert!(is_valid_logind_session_id(&"s".repeat(128)));
    assert!(!is_valid_logind_session_id(&"s".repeat(129)));
    // Multibyte UTF-8: 43 CJK chars == 129 bytes > MAX_LOGIND_SESSION_ID_BYTES (128).
    assert!(is_valid_logind_session_id(&"会".repeat(42)));
    assert!(!is_valid_logind_session_id(&"会".repeat(43)));
    assert!(!is_valid_logind_session_id(""));

    assert!(is_valid_ppd_profile("power-saver"));
    assert!(is_valid_ppd_profile("balanced"));
    assert!(is_valid_ppd_profile("performance"));
    assert!(is_valid_ppd_profile(&"p".repeat(64)));
    assert!(!is_valid_ppd_profile(&"p".repeat(65)));
    // NOTE: `is_valid_ppd_profile` checks `profile.len()` (UTF-8 bytes) against
    // `MAX_PPD_PROFILE_CHARS` (64), so 22 CJK chars (66 bytes) are rejected even though chars <= 64.
    assert!(is_valid_ppd_profile(&"档".repeat(21)));
    assert!(!is_valid_ppd_profile(&"档".repeat(22)));
    assert!(!is_valid_ppd_profile(""));

    for ch in ALL_17_BIDI_CHARS {
        let sid = format!("c2{ch}x");
        let prof = format!("bal{ch}anced");
        assert!(!is_valid_logind_session_id(&sid), "bidi sid={sid:?}");
        assert!(!is_valid_ppd_profile(&prof), "bidi profile={prof:?}");
    }

    for ch in c0_del_c1_controls() {
        let sid = format!("c2{ch}x");
        let prof = format!("bal{ch}anced");
        assert!(!is_valid_logind_session_id(&sid), "ctrl sid={sid:?}");
        assert!(!is_valid_ppd_profile(&prof), "ctrl profile={prof:?}");
    }

    for ch in UNICODE_WHITESPACE {
        let sid = format!("c2{ch}x");
        let prof = format!("bal{ch}anced");
        assert!(!is_valid_logind_session_id(&sid), "ws sid={sid:?}");
        assert!(!is_valid_ppd_profile(&prof), "ws profile={prof:?}");
    }
}
